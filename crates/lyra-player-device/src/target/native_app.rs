use core::sync::atomic::Ordering;

use canopus_abi::{AppEntryV1, ContextV1};
use canopus_runtime::launcher;
use canopus_target_private::*;

use super::runtime::*;
use super::ui;

pub const PAGE_COUNT: usize = 3;
pub const PAGE_LIBRARY: usize = 0;
pub const PAGE_PLAYER: usize = 1;
pub const PAGE_COLLECTION: usize = 2;

pub const DISPLAY_NAME: &[u8] = b"vibmusic\0";
pub const LAUNCHER_ICON: &[u8] = b"/data/canopus/m.vib_player/appicon.bin\0";
const PAGE_NAMES: [&[u8]; PAGE_COUNT] = [b"vib_player_library\0", b"vib_player_player\0", b"vib_player_collection\0"];

static mut PAGE_DESCRIPTORS: core::mem::MaybeUninit<[firmware_page_descriptor; PAGE_COUNT]> =
    core::mem::MaybeUninit::uninit();

static mut LIVE_PAGES: [*mut firmware_page_descriptor; PAGE_COUNT] =
    [core::ptr::null_mut(); PAGE_COUNT];

fn remember_live_page(index: usize, page: *mut firmware_page_descriptor) {

    unsafe { (*core::ptr::addr_of_mut!(LIVE_PAGES))[index] = page };
}

pub fn live_page_ptr(index: usize) -> *mut firmware_page_descriptor {

    let live = unsafe { (*core::ptr::addr_of!(LIVE_PAGES))[index] };
    if live.is_null() {
        page_descriptor_ptr(index)
    } else {
        live
    }
}

pub fn page_descriptor_ptr(index: usize) -> *mut firmware_page_descriptor {

    unsafe {
        core::ptr::addr_of_mut!(PAGE_DESCRIPTORS)
            .cast::<firmware_page_descriptor>()
            .add(index)
    }
}

fn descriptor_init(index: usize, name: &[u8], page_id: u16) {
    let descriptor = page_descriptor_ptr(index);

    unsafe {
        core::ptr::write_bytes(
            descriptor.cast::<u8>(),
            0,
            core::mem::size_of::<firmware_page_descriptor>(),
        );
        (*descriptor).page_name = name.as_ptr() as *mut core::ffi::c_void;
        (*descriptor).page_id = page_id;
        (*descriptor).on_signal = page_on_signal as *const () as *mut core::ffi::c_void;
        (*descriptor).on_create = page_on_create as *const () as *mut core::ffi::c_void;
        (*descriptor).on_resume = page_on_resume as *const () as *mut core::ffi::c_void;
        #[cfg(not(any(
            feature = "target-xiaomi-band-11-4-100-139",
            feature = "target-xiaomi-band-11-4-100-155",
            feature = "target-xiaomi-band-11-4-100-179"
        )))]
        {

            (*descriptor).on_pause = page_on_pause as *const () as *mut core::ffi::c_void;
            (*descriptor).on_ui_destroy =
                page_on_destroy as *const () as *mut core::ffi::c_void;
        }
        #[cfg(any(
            feature = "target-xiaomi-band-11-4-100-139",
            feature = "target-xiaomi-band-11-4-100-155",
            feature = "target-xiaomi-band-11-4-100-179"
        ))]
        {
            (*descriptor).on_pause = page_on_pause as *const () as *mut core::ffi::c_void;
            (*descriptor).on_ui_destroy = page_on_destroy as *const () as *mut core::ffi::c_void;
        }
    }
}

pub unsafe fn install_stage(ctx: *const ContextV1, stage: u32) -> Result<(), i32> {
    if !initialized() {
        return Err(-1);
    }
    let r = runtime();
    match stage {
        1 => {
            ui::assets::ensure_launcher_icon();
            if r.app_id.load(Ordering::Acquire) != 0 {
                return Ok(());
            }
            for (index, name) in PAGE_NAMES.iter().enumerate() {
                descriptor_init(index, name, index as u16);
            }
            let pages: [*mut core::ffi::c_void; PAGE_COUNT] =
                core::array::from_fn(|index| page_descriptor_ptr(index).cast());
            let entry = AppEntryV1 {
                struct_size: core::mem::size_of::<AppEntryV1>() as u32,
                label: DISPLAY_NAME.as_ptr().cast(),
                icon: LAUNCHER_ICON.as_ptr().cast(),
                pages: pages.as_ptr(),
                page_count: PAGE_COUNT as u32,
            };

            match unsafe { launcher::register_app(ctx.cast(), &entry) } {
                Ok(app_id) => {
                    r.app_id.store(u32::from(app_id), Ordering::Release);
                    r.app_state.store(APP_PENDING, Ordering::Release);
                    r.app_error.store(0, Ordering::Release);
                    Ok(())
                }
                Err(error) => {
                    r.app_error.store(error, Ordering::Release);
                    r.app_state.store(APP_FAILED, Ordering::Release);
                    Err(error)
                }
            }
        }
        2 => {
            if r.app_id.load(Ordering::Acquire) == 0 {
                return Err(-1);
            }
            r.app_state.store(APP_OK, Ordering::Release);
            r.app_error.store(0, Ordering::Release);
            Ok(())
        }
        _ => Err(-22),
    }
}

pub fn navigation_key(page_index: usize) -> Option<u32> {
    if !initialized() || page_index >= PAGE_COUNT {
        return None;
    }
    let r = runtime();
    let app_id = r.app_id.load(Ordering::Acquire);
    (r.app_state.load(Ordering::Acquire) == APP_OK && app_id != 0)
        .then_some((app_id << 16) | page_index as u32)
}

fn page_id_of(page: *mut firmware_page_descriptor) -> usize {
    if page.is_null() {
        return usize::MAX;
    }

    usize::from(unsafe { (*page).page_id })
}

extern "C" fn page_on_signal(
    _page: *mut firmware_page_descriptor,
    _event: u32,
    _payload: *mut core::ffi::c_void,
) -> i32 {
    0
}

extern "C" fn page_on_create(
    page: *mut firmware_page_descriptor,
    root: *mut core::ffi::c_void,
    _start_data: *mut core::ffi::c_void,
) -> i32 {
    let index = page_id_of(page);
    if index >= PAGE_COUNT {
        return -1;
    }
    runtime().active_page.store(index as u32, Ordering::Release);
    remember_live_page(index, page);
    ui::page_create(index, root)
}

extern "C" fn page_on_resume(page: *mut firmware_page_descriptor) -> i32 {
    let index = page_id_of(page);
    if index >= PAGE_COUNT {
        return -1;
    }
    runtime().active_page.store(index as u32, Ordering::Release);
    remember_live_page(index, page);
    ui::page_resume(index)
}

extern "C" fn page_on_pause(page: *mut firmware_page_descriptor) -> i32 {
    let index = page_id_of(page);
    if index >= PAGE_COUNT {
        return -1;
    }
    ui::page_pause(index)
}

extern "C" fn page_on_destroy(page: *mut firmware_page_descriptor) -> i32 {
    let index = page_id_of(page);
    if index >= PAGE_COUNT {
        return -1;
    }
    ui::page_destroy(index)
}
