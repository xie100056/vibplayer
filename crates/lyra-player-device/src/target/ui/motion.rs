use core::ffi::c_void;

use canopus_target_private::*;
pub use lyra_player_core::motion::*;

use super::lv;

const FRAME_MS: u32 = 33;

pub struct Clock {
    timer: lv::Obj,
}

impl Clock {
    pub const fn new() -> Self {
        Self { timer: lv::NULL }
    }

    pub fn start(&mut self, frame: extern "C" fn(*mut c_void)) {
        if self.timer.is_null() {
            self.timer = unsafe { lvx_timer_create(frame, FRAME_MS, core::ptr::null_mut()) };
        }
    }

    pub fn is_running(&self) -> bool {
        !self.timer.is_null()
    }

    pub fn stop(&mut self) {
        if !self.timer.is_null() {
            unsafe { lvx_timer_delete(self.timer) };
            self.timer = lv::NULL;
        }
    }
}
