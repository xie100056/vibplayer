use alloc::{string::String, vec::Vec};
use core::ffi::c_void;

use canopus_target_private::{canopus_fw_clock_gettime, get_errno, nuttx_read, stock_timespec_t};
use lyra_player_core::playback::{
    AudioSink, MediaControl, PlaybackState, Player, SampleClock,
};

use super::storage;

const CONTROL_PLAY: u32 = 1;
const CONTROL_PAUSE: u32 = 2;
const CONTROL_NEXT: u32 = 3;
const CONTROL_PREVIOUS: u32 = 4;
const EAGAIN: i32 = -11;

const EINVAL: i32 = -22;
const EIO: i32 = -5;
const CLOCK_MONOTONIC: u32 = 1;

const STAGE_NONE: u8 = 0;
const STAGE_AUDIO_OPEN: u8 = 1;
const STAGE_LOCAL_OPEN: u8 = 2;
const STAGE_LOCAL_STAT: u8 = 3;
const STAGE_LOCAL_CONVERT: u8 = 4;
const STAGE_LOCAL_ARM: u8 = 5;
const STAGE_AUDIO_WRITE: u8 = 6;
const STAGE_AUDIO_CONTROL: u8 = 7;

fn module_relative(path: &str) -> Result<String, i32> {
    for prefix in [
        "/data/canopus/m.vib_player/",
        "/data/canopus/m.lyra_player/",
    ] {
        if let Some(rest) = path.strip_prefix(prefix) {
            if rest.is_empty() {
                return Err(-22);
            }
            return Ok(String::from(rest));
        }
    }
    Err(-22)
}

pub(super) fn monotonic_ms() -> Option<u64> {
    let mut time = stock_timespec_t {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let result =
        unsafe { canopus_fw_clock_gettime(CLOCK_MONOTONIC, core::ptr::addr_of_mut!(time)) };
    if result != 0 || time.tv_sec < 0 || time.tv_nsec < 0 || time.tv_nsec >= 1_000_000_000 {
        return None;
    }
    Some(
        (time.tv_sec as u64)
            .saturating_mul(1_000)
            .saturating_add(time.tv_nsec as u64 / 1_000_000),
    )
}

fn neg_errno(raw: i32) -> i32 {
    if raw == -1 {
        let errno = unsafe { get_errno() };
        if errno > 0 {
            return -errno;
        }
    }
    raw
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct ControlEventV1 {
    struct_size: u32,
    kind: u32,
    sequence: u32,
    reserved: u32,
}

const DRY_BYTES_PER_MS: u64 = 16;

#[derive(Clone, Copy)]
struct DryRun {
    volume: u32,
    credit: u64,
    last_ms: u64,
}

pub struct AudioDevice {
    dry: Option<DryRun>,
    fd: i32,
    local_fd: i32,
    last_stage: u8,
    position_base_ms: u32,
    position_started_at_ms: Option<u64>,
    samples: SampleClock,
    stream_active: bool,

    feed_epoch: u32,
    draining: bool,

    track_bytes: u32,
    buffered: usize,
    offset: usize,
}

impl AudioDevice {
    pub const fn new() -> Self {
        Self {
            dry: None,
            fd: -1,
            local_fd: -1,
            last_stage: STAGE_NONE,
            position_base_ms: 0,
            position_started_at_ms: None,
            samples: SampleClock::new(),
            stream_active: false,
            feed_epoch: 0,
            draining: false,
            track_bytes: 0,
            buffered: 0,
            offset: 0,
        }
    }

    fn stage_name(stage: u8) -> &'static str {
        match stage {
            STAGE_AUDIO_OPEN => "audio_open",
            STAGE_LOCAL_OPEN => "local_open",
            STAGE_LOCAL_STAT => "local_stat",
            STAGE_LOCAL_CONVERT => "local_convert",
            STAGE_LOCAL_ARM => "local_arm",
            STAGE_AUDIO_WRITE => "audio_write",
            STAGE_AUDIO_CONTROL => "audio_control",
            _ => "audio",
        }
    }

    pub fn failure_stage(&self) -> &'static str {
        Self::stage_name(self.last_stage)
    }

    pub fn poll_headset_control(&mut self) -> Result<Option<Option<MediaControl>>, i32> {
        if self.fd < 0 {
            return Ok(None);
        }
        let mut event = ControlEventV1::default();
        let count = unsafe {
            nuttx_read(
                self.fd,
                core::ptr::addr_of_mut!(event).cast::<c_void>(),
                core::mem::size_of::<ControlEventV1>() as u32,
            )
        };
        if count < 0 {
            let error = neg_errno(count);
            if error == EAGAIN {
                return Ok(None);
            }
            self.last_stage = STAGE_AUDIO_CONTROL;
            return Err(error);
        }
        if count as usize != core::mem::size_of::<ControlEventV1>() {
            self.last_stage = STAGE_AUDIO_CONTROL;
            return Err(EIO);
        }
        Ok(Some(match event.kind {
            CONTROL_PLAY => Some(MediaControl::Play),
            CONTROL_PAUSE => Some(MediaControl::Pause),
            CONTROL_NEXT => Some(MediaControl::Next),
            CONTROL_PREVIOUS => Some(MediaControl::Previous),

            _ => None,
        }))
    }

    pub fn is_open(&self) -> bool {

        super::haptic::is_started()
    }

    pub fn local_is_open(&self) -> bool {
        self.stream_active
    }

    pub fn volume_percent(&mut self) -> Result<u8, i32> {

        Ok(super::haptic::volume())
    }

    fn freeze_position_clock(&mut self) {
        let Some(started_at) = self.position_started_at_ms.take() else {
            return;
        };
        let Some(now) = monotonic_ms() else {
            return;
        };
        self.position_base_ms = self
            .position_base_ms
            .saturating_add(now.saturating_sub(started_at).min(u64::from(u32::MAX)) as u32);
    }

    pub fn start_local(&mut self, path: &str, player: &mut Player) -> Result<(), i32> {
        self.stop_local();
        self.dry = storage::dry_run_enabled().then(|| DryRun {
            volume: self.dry.map_or(100, |dry| dry.volume),
            credit: 0,
            last_ms: monotonic_ms().unwrap_or(0),
        });
        if !storage::is_module_path(path) {
            return Err(-2);
        }
        self.position_base_ms = 0;
        self.position_started_at_ms = None;
        self.samples.reset(0);
        self.buffered = 0;
        self.offset = 0;
        self.draining = false;
        self.track_bytes = 0;
        self.last_stage = STAGE_LOCAL_OPEN;

        self.open_local(path)?;
        self.position_started_at_ms = monotonic_ms();
        player.prebuffered_stream_started(String::from("local"));
        self.stream_active = true;
        self.pump_local(player)
    }

    fn open_local(&mut self, path: &str) -> Result<(), i32> {
        let ctx = crate::module::context();
        if ctx.is_null() {
            return Err(-22);
        }
        let relative = module_relative(path)?;

        let mut names: Vec<String> = alloc::vec![relative.clone()];
        if let Some(stem) = relative.strip_suffix("/haptic.pcm") {
            names.push(alloc::format!("{stem}/audio.mp3"));
        }
        if let Some(stem) = relative.strip_suffix("/audio.mp3") {
            names.push(alloc::format!("{stem}/haptic.pcm"));
        }

        let mut last = -1;
        for name in &names {

            self.last_stage = STAGE_LOCAL_STAT;
            let size = match canopus_runtime::fs::stat(ctx, name) {
                Ok(stat) if stat.size > 0 => stat.size as u64,
                Ok(_) => {
                    last = -84;
                    continue;
                }
                Err(error) => {
                    last = error;
                    continue;
                }
            };

            self.last_stage = STAGE_LOCAL_CONVERT;
            let playable = match self.strip_container(name, size) {
                Ok(playable) => playable,
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            let (name, size) = playable;
            if size == 0 {
                last = -84;
                continue;
            }
            if size > u64::from(super::haptic::MAX_SAMPLES) {

                last = -27;
                continue;
            }
            let mut c_play = Vec::with_capacity(super::haptic::ROOT_PREFIX.len() + name.len() + 1);
            c_play.extend_from_slice(super::haptic::ROOT_PREFIX);
            c_play.extend_from_slice(name.as_bytes());
            c_play.push(0);
            self.last_stage = STAGE_LOCAL_ARM;
            let rc = super::haptic::play(&c_play, size as u32);
            self.local_fd = -1;
            self.buffered = 0;
            self.offset = 0;
            self.track_bytes = size as u32;
            if rc != 0 {
                return Err(rc);
            }
            return Ok(());
        }
        Err(last)
    }

    fn strip_container(&mut self, name: &str, size: u64) -> Result<(String, u64), i32> {
        const HEADER: u64 = 16;
        const CHUNK: usize = 4096;
        let ctx = crate::module::context();

        let mut header = [0u8; 16];
        let mut filled = 0usize;
        {
            let mut file = canopus_runtime::fs::File::open(ctx, name, canopus_abi::FS_READ)?;
            while filled < header.len() {
                match file.read(&mut header[filled..]) {
                    Ok(0) => break,
                    Ok(count) => filled += count,
                    Err(error) => return Err(error),
                }
            }
        }
        if filled < 16 || &header[0..4] != b"VHAP" {
            return Ok((String::from(name), size));
        }
        if size <= HEADER {
            return Err(-84);
        }
        let declared_rate = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        let target = super::haptic::PCM_RATE_HZ;

        if !(4000..=48000).contains(&declared_rate) {
            return Err(-84);
        }

        let stripped = alloc::format!("{name}.s8");
        let mut source = canopus_runtime::fs::File::open(ctx, name, canopus_abi::FS_READ)?;

        let mut sink = canopus_runtime::fs::File::open(
            ctx,
            &stripped,
            canopus_abi::FS_WRITE | canopus_abi::FS_CREATE | canopus_abi::FS_TRUNC,
        )?;

        const Q: u32 = 16;
        const ONE: u64 = 1 << Q;
        let step_q: u64 = (u64::from(declared_rate) * ONE) / u64::from(target);
        if step_q == 0 {
            return Err(-84);
        }
        let mut buffer = [0u8; CHUNK];

        let mut pending: alloc::vec::Vec<i32> = alloc::vec::Vec::with_capacity(CHUNK + 2);
        let mut base_index: u64 = 0;
        let mut next_q: u64 = 0;
        let mut skip = HEADER;
        let mut written = 0u64;
        let mut out_block: alloc::vec::Vec<u8> = alloc::vec::Vec::with_capacity(CHUNK);

        loop {
            let count = match source.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) => return Err(error),
            };

            let start = (skip.min(count as u64)) as usize;
            skip -= start as u64;
            for byte in &buffer[start..count] {

                pending.push(i32::from(*byte) - 128);
            }

            out_block.clear();
            loop {
                let needed = next_q >> Q;
                if needed + 1 < base_index + pending.len() as u64 {
                    let local = (needed - base_index) as usize;
                    let frac = (next_q & (ONE - 1)) as i64;
                    let a = i64::from(pending[local]);
                    let b = i64::from(pending[local + 1]);

                    let value = (a * (ONE as i64 - frac) + b * frac + (ONE as i64 / 2)) >> Q;
                    let value = value.clamp(-127, 127) as i32 as i8;
                    out_block.push(value as u8);
                    next_q += step_q;
                } else {
                    break;
                }
            }
            if !out_block.is_empty() {
                let mut offset = 0usize;
                while offset < out_block.len() {
                    match sink.write(&out_block[offset..]) {
                        Ok(0) => return Err(-5),
                        Ok(step_written) => offset += step_written,
                        Err(error) => return Err(error),
                    }
                }
                written += out_block.len() as u64;
            }

            let keep_from = next_q >> Q;
            if keep_from > base_index {
                let drop = ((keep_from - base_index) as usize).min(pending.len());
                pending.drain(..drop);
                base_index += drop as u64;
            }
        }
        let _ = sink.sync();
        drop(sink);
        drop(source);
        if written == 0 {
            return Err(-84);
        }
        Ok((stripped, written))
    }

    pub fn pump_local(&mut self, player: &mut Player) -> Result<(), i32> {
        if !self.stream_active {
            return Ok(());
        }

        self.sync_status(player)
    }

    fn sync_status(&mut self, player: &mut Player) -> Result<(), i32> {
        if self.dry.is_some() {
            if self.draining {
                self.stream_active = false;
                player.state = PlaybackState::Draining;
            } else if player.state != PlaybackState::Paused {
                player.state = PlaybackState::Playing;
            }
            if let Some(position) = self.playback_position_ms() {
                player.sync_position(position);
            }
            return Ok(());
        }

        if let Some(position) = self.playback_position_ms() {
            player.sync_position(position);
        }
        if player.state == PlaybackState::Paused {
            return Ok(());
        }

        if self.track_finished() {
            let _ = super::haptic::stop();
            self.stream_active = false;
            self.track_bytes = 0;
            player.state = PlaybackState::Draining;
            return Ok(());
        }
        player.state = PlaybackState::Playing;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn seek_local(&mut self, target_ms: u32, player: &mut Player) -> Result<u32, i32> {
        if self.track_bytes == 0 {
            return Err(EINVAL);
        }
        let total_ms = (u64::from(self.track_bytes) * 1_000
            / u64::from(super::haptic::PCM_RATE_HZ)) as u32;
        if target_ms >= total_ms {
            return Err(EINVAL);
        }
        let remain_paused = player.state == PlaybackState::Paused;
        let position_ms = if target_ms == 0 { 0 } else { target_ms };
        AudioSink::stop(self)?;
        self.position_base_ms = position_ms;
        self.samples.reset(position_ms);
        self.buffered = 0;
        self.offset = 0;
        self.draining = false;
        self.position_started_at_ms = monotonic_ms();
        self.stream_active = true;
        player.prebuffered_stream_started_at(String::from("local"), position_ms);
        self.pump_local(player)?;
        if remain_paused {
            AudioSink::pause(self)?;
            player.state = lyra_player_core::playback::PlaybackState::Paused;
        }
        Ok(position_ms)
    }

    pub fn playback_position_ms(&self) -> Option<u32> {
        if !self.stream_active {
            return None;
        }
        let Some(started_at) = self.position_started_at_ms else {
            return Some(self.position_base_ms);
        };
        let elapsed_ms = monotonic_ms()?.saturating_sub(started_at);
        let mut position = self
            .position_base_ms
            .saturating_add(elapsed_ms.min(u64::from(u32::MAX)) as u32);

        if self.track_bytes != 0 {
            let total_ms = (u64::from(self.track_bytes) * 1_000
                / u64::from(super::haptic::PCM_RATE_HZ)) as u32;
            position = position.min(total_ms);
        }
        Some(position)
    }

    fn track_finished(&self) -> bool {
        if self.track_bytes == 0 {
            return false;
        }
        let total_ms =
            (u64::from(self.track_bytes) * 1_000 / u64::from(super::haptic::PCM_RATE_HZ)) as u32;
        self.playback_position_ms()
            .is_some_and(|position| position >= total_ms)
    }

    pub fn stop_local(&mut self) {
        if self.stream_active || self.local_fd >= 0 || self.feed_epoch != 0 {
            let _ = AudioSink::stop(self);
        }
        self.stream_active = false;
        self.draining = false;
        self.buffered = 0;
        self.offset = 0;
        self.close_local();
    }

    pub fn abort_local(&mut self) {
        self.stop_local();
    }

    fn close_local(&mut self) {

        self.local_fd = -1;
    }
}

impl AudioSink for AudioDevice {
    type Error = i32;

    fn configure_mp3(&mut self) -> Result<(), Self::Error> {

        super::haptic::configure()
    }

    fn start(&mut self) -> Result<(), Self::Error> {
        super::haptic::start()?;

        self.position_started_at_ms = monotonic_ms();
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        if let Some(dry) = &mut self.dry {
            let now = monotonic_ms().unwrap_or(dry.last_ms);
            dry.credit =
                (dry.credit + now.saturating_sub(dry.last_ms) * DRY_BYTES_PER_MS).min(64 * 1024);
            dry.last_ms = now;
            let accepted = (bytes.len() as u64).min(dry.credit);
            dry.credit -= accepted;
            return Ok(accepted as usize);
        }
        self.last_stage = STAGE_AUDIO_WRITE;

        let _ = bytes;
        Ok(bytes.len())
    }

    fn pause(&mut self) -> Result<(), Self::Error> {
        self.freeze_position_clock();
        super::haptic::pause()
    }

    fn resume(&mut self) -> Result<(), Self::Error> {
        super::haptic::resume()?;
        self.position_started_at_ms = if self.dry.is_some() {
            monotonic_ms()
        } else {
            None
        };
        Ok(())
    }

    fn stop(&mut self) -> Result<(), Self::Error> {
        super::haptic::stop()?;
        self.position_base_ms = 0;
        self.position_started_at_ms = None;
        self.samples.reset(0);
        self.stream_active = false;
        Ok(())
    }

    fn drain(&mut self) -> Result<(), Self::Error> {
        super::haptic::drain()
    }

    fn set_volume(&mut self, percent: u8) -> Result<(), Self::Error> {
        super::haptic::set_volume(percent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_relative_strips_the_module_directory() {
        assert_eq!(
            module_relative("/data/canopus/m.vib_player/tracks/7/haptic.pcm"),
            Ok(String::from("tracks/7/haptic.pcm"))
        );

        assert_eq!(
            module_relative("/data/canopus/m.lyra_player/tracks/7/haptic.pcm"),
            Ok(String::from("tracks/7/haptic.pcm"))
        );

        assert_eq!(module_relative("/data/hapticplayer/sample.bin"), Err(-22));
        assert_eq!(module_relative("/data/canopus/m.vib_player/"), Err(-22));
    }

    #[test]
    fn track_length_bounds_the_position_clock() {

        assert_eq!(12_000u64 * 1_000 / u64::from(super::super::haptic::PCM_RATE_HZ), 1_000);
        assert_eq!(3_600_000u64 * 1_000 / u64::from(super::super::haptic::PCM_RATE_HZ), 300_000);
    }
}
