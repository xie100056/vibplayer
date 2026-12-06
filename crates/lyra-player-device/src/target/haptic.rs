use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use canopus_target_private::{nuttx_close, nuttx_open, nuttx_write};

const O_RDWR: i32 = 3;

const RTP_PATH: &[u8] = b"/dev/haptic_rtp\0";
const CONTROL_PATH: &[u8] = b"/dev/haptic_control\0";

const OP_CONFIGURE_FILE: u8 = 7;
const OP_CLEAR: u8 = 6;

const MAX_PAYLOAD: usize = 168;

pub const MAX_SAMPLES: u32 = 3_600_000;

pub const ROOT_PREFIX: &[u8] = b"/data/canopus/m.vib_player/";

const MAX_VOLUME: u32 = 100;

static READY: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: AtomicI32 = AtomicI32::new(0);
static SAMPLES: AtomicU32 = AtomicU32::new(0);
static PLAYING: AtomicBool = AtomicBool::new(false);
static VOLUME: AtomicU32 = AtomicU32::new(MAX_VOLUME);

fn set_error(errno: i32) -> i32 {
    LAST_ERROR.store(errno, Ordering::Release);
    errno
}

pub fn last_error() -> i32 {
    LAST_ERROR.load(Ordering::Acquire)
}

pub fn volume() -> u8 {
    VOLUME.load(Ordering::Acquire) as u8
}

pub fn is_started() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn is_playing() -> bool {
    PLAYING.load(Ordering::Acquire)
}

pub fn played_samples() -> u32 {
    SAMPLES.load(Ordering::Acquire)
}

pub fn buffered() -> usize {

    0
}

fn write_all(path: &[u8], data: &[u8]) -> i32 {
    let fd = unsafe { nuttx_open(path.as_ptr(), O_RDWR) };
    if fd < 0 {
        return fd;
    }
    let mut done = 0usize;
    let mut rc = 0i32;
    while done < data.len() {
        let n = unsafe {
            nuttx_write(
                fd,
                data[done..].as_ptr() as *const core::ffi::c_void,
                (data.len() - done) as u32,
            )
        };
        if n <= 0 {
            rc = if n < 0 { n } else { -5 };
            break;
        }
        done += n as usize;
    }
    let _ = unsafe { nuttx_close(fd) };
    rc
}

fn rtp_command(op: u8, arg: u32, payload: &[u8]) -> i32 {
    let mut frame = [0u8; 16 + MAX_PAYLOAD];
    if payload.len() > MAX_PAYLOAD {
        return -22;
    }
    frame[0] = b'H';
    frame[1] = b'A';
    frame[2] = b'P';
    frame[3] = b'1';
    frame[4] = op;
    frame[5] = 1;
    frame[6] = 0;
    frame[7] = 0;
    frame[8..12].copy_from_slice(&arg.to_le_bytes());
    frame[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    frame[16..16 + payload.len()].copy_from_slice(payload);
    write_all(RTP_PATH, &frame[..16 + payload.len()])
}

fn control(op: u32) -> i32 {
    let mut frame = [0u8; 16];
    frame[0] = b'H';
    frame[1] = b'P';
    frame[2] = b'C';
    frame[3] = b'1';
    frame[4..8].copy_from_slice(&op.to_le_bytes());
    frame[8..12].copy_from_slice(&1u32.to_le_bytes());
    frame[12..16].copy_from_slice(&0u32.to_le_bytes());
    write_all(CONTROL_PATH, &frame)
}

pub fn configure() -> Result<(), i32> {
    if READY.load(Ordering::Acquire) {
        return Ok(());
    }

    LAST_ERROR.store(0, Ordering::Release);
    READY.store(true, Ordering::Release);
    Ok(())
}

mod armed {
    use core::sync::atomic::{AtomicU32, Ordering};

    pub const CAPACITY: usize = 160;

    static LEN: AtomicU32 = AtomicU32::new(0);
    static SAMPLES: AtomicU32 = AtomicU32::new(0);
    static mut PATH: [u8; CAPACITY] = [0; CAPACITY];

    pub fn remember(path: &[u8], samples: u32) {
        let n = path.len().min(CAPACITY);

        unsafe {
            let dst = core::ptr::addr_of_mut!(PATH).cast::<u8>();
            for i in 0..n {
                dst.add(i).write(path[i]);
            }
        }
        LEN.store(n as u32, Ordering::Release);
        SAMPLES.store(samples, Ordering::Release);
    }

    pub fn forget() {
        LEN.store(0, Ordering::Release);
        SAMPLES.store(0, Ordering::Release);
    }

    pub fn take(buf: &mut [u8]) -> Option<(usize, u32)> {
        let n = LEN.load(Ordering::Acquire) as usize;
        if n == 0 || n > CAPACITY || n > buf.len() {
            return None;
        }

        unsafe {
            let src = core::ptr::addr_of!(PATH).cast::<u8>();
            for i in 0..n {
                buf[i] = src.add(i).read();
            }
        }
        Some((n, SAMPLES.load(Ordering::Acquire)))
    }
}

pub fn play(path: &[u8], samples: u32) -> i32 {
    if path.is_empty() || path[path.len() - 1] != 0 {
        return set_error(-22);
    }
    if samples == 0 || samples > MAX_SAMPLES {
        return set_error(-22);
    }
    let path_len = path.len();
    if path_len < 7 || &path[..6] != b"/data/" {

        return set_error(-22);
    }
    let volume = VOLUME.load(Ordering::Acquire).min(MAX_VOLUME);
    let mut payload = [0u8; MAX_PAYLOAD];

    payload[0..4].copy_from_slice(&0u32.to_le_bytes());
    payload[4..8].copy_from_slice(&volume.to_le_bytes());
    if 8 + path_len > payload.len() {
        return set_error(-22);
    }
    payload[8..8 + path_len].copy_from_slice(path);
    let total = 8 + path_len;

    let _ = control(2);
    PLAYING.store(false, Ordering::Release);

    let rc = rtp_command(OP_CLEAR, 0, &[]);
    if rc != 0 {
        return set_error(rc);
    }

    let rc = rtp_command(OP_CONFIGURE_FILE, samples, &payload[..total]);
    if rc != 0 {
        return set_error(rc);
    }
    SAMPLES.store(0, Ordering::Release);

    let rc = control(1);
    if rc != 0 {
        return set_error(rc);
    }
    PLAYING.store(true, Ordering::Release);
    armed::remember(path, samples);
    set_error(0)
}

pub fn prepare(path: &[u8], samples: u32) -> i32 {
    play(path, samples)
}

pub fn start() -> Result<(), i32> {
    configure()?;

    if !PLAYING.load(Ordering::Acquire) {
        return Ok(());
    }
    Ok(())
}

pub fn pause() -> Result<(), i32> {

    let rc = control(2);
    PLAYING.store(false, Ordering::Release);
    if rc != 0 { Err(set_error(rc)) } else { Ok(()) }
}

pub fn resume() -> Result<(), i32> {
    let rc = control(1);
    PLAYING.store(rc == 0, Ordering::Release);
    if rc != 0 { Err(set_error(rc)) } else { Ok(()) }
}

pub fn stop() -> Result<(), i32> {
    let rc = control(2);
    PLAYING.store(false, Ordering::Release);
    SAMPLES.store(0, Ordering::Release);
    armed::forget();
    if rc != 0 { Err(set_error(rc)) } else { Ok(()) }
}

pub fn clear() -> Result<(), i32> {
    let rc = stop()?;
    let _ = rtp_command(OP_CLEAR, 0, &[]);
    Ok(rc)
}

pub fn drain() -> Result<(), i32> {
    Ok(())
}

pub fn set_volume(percent: u8) -> Result<(), i32> {
    let p = u32::from(percent.min(MAX_VOLUME as u8));
    let previous = VOLUME.swap(p, Ordering::AcqRel);
    if previous == p {
        return Ok(());
    }

    let mut path = [0u8; armed::CAPACITY];
    let Some((len, samples)) = armed::take(&mut path) else {
        return Ok(());
    };
    let was_playing = PLAYING.load(Ordering::Acquire);
    let rc = play(&path[..len], samples);
    if rc != 0 {
        return Err(rc);
    }
    if !was_playing {

        let rc = control(2);
        PLAYING.store(false, Ordering::Release);
        if rc != 0 {
            return Err(rc);
        }
    }
    Ok(())
}

pub fn note_elapsed_samples(count: u32) {
    SAMPLES.store(count, Ordering::Release);
}

pub fn feed_mp3(bytes: &[u8]) -> usize {
    bytes.len()
}

pub fn feed_pcm_u8(bytes: &[u8], _rate_hz: u32) -> usize {
    bytes.len()
}

pub const PCM_RATE_HZ: u32 = 12000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_ceiling_matches_the_module() {

        assert_eq!(MAX_PAYLOAD - 9, 159);
        assert!(MAX_PAYLOAD <= 168);
    }

    #[test]
    fn rejects_paths_outside_data() {
        assert_eq!(play(b"tracks/1/haptic.pcm\0", 100), -22);
        assert_eq!(play(b"/data/\0", 0), -22);
    }

    #[test]
    fn rate_is_the_module_rate() {
        assert_eq!(PCM_RATE_HZ, 12000);
    }
}
