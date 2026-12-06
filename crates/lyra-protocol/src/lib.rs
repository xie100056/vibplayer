#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

mod codec;
mod crc;

pub use codec::*;
pub use crc::{Crc32, crc32};

pub const MODULE_ID: &str = "vib_player";

pub const VERSION: u8 = 2;

pub const MIN_VERSION: u8 = 1;

pub const CAP_STREAM: u8 = 1;
pub const MAX_PLAYLISTS: usize = 32;
pub const MAX_PLAYLIST_NAME: usize = 64;
pub const MAX_PLAYLIST_TRACKS: usize = 1024;

pub const FRAME_MAX: usize = 480;

pub const DATA_MAX: usize = 464;

pub const PROGRESS_STEP: u32 = 4 * 1024;
pub const WINDOW: u32 = 16 * 1024;

pub const MAX_NAME: usize = 96;
pub const MAX_ARTISTS: usize = 4;
pub const MAX_ARTIST: usize = 48;
pub const MAX_ALBUM: usize = 64;

pub const MAX_AUDIO_BYTES: u32 = 64 * 1024 * 1024;
pub const MAX_COVER_BYTES: u32 = 256 * 1024;
pub const MAX_LYRICS_BYTES: u32 = 64 * 1024;
