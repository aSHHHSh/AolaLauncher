//! Android 控制器的离线回归测试，无需手机、网络或 NDK。
//! 在 AolaLauncherAndroid 下执行 rustc --edition=2024 --test host-tests.rs -o target/host-tests.exe
#![allow(dead_code)]

#[path = "upstream/ruffle/android/src/display.rs"]
mod display;
#[path = "upstream/ruffle/android/src/frame_window.rs"]
mod frame_window;
#[path = "upstream/ruffle/android/src/gesture.rs"]
mod gesture;
#[path = "upstream/ruffle/android/src/mem_gov.rs"]
mod mem_gov;
#[path = "upstream/ruffle/android/src/pacing.rs"]
mod pacing;
#[path = "upstream/ruffle/android/src/reclaim.rs"]
mod reclaim;

// 复用实际内存遥测。离线测试不触发渲染回调，也不允许访问用户缓存目录。
extern crate self as ruffle_core;
#[path = "../AolaLauncher/upstream/ruffle/core/src/aola_telemetry.rs"]
mod aola_telemetry;
mod aola_motion_interp {
    pub fn mark_scene_cut() {}
}
mod prefs {
    pub fn data_dir() -> std::path::PathBuf {
        panic!("离线测试不能访问应用数据目录")
    }
}
