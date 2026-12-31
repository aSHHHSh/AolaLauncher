//! Android 控制器的离线回归测试，无需手机、网络或 NDK。
//! 在 AolaLauncherAndroid 下执行 rustc --edition=2024 --test host-tests.rs -o target/host-tests.exe
#![allow(dead_code)]

#[path = "upstream/ruffle/android/src/display.rs"]
mod display;
#[path = "upstream/ruffle/android/src/frame_window.rs"]
mod frame_window;
#[path = "upstream/ruffle/android/src/gesture.rs"]
mod gesture;
#[path = "upstream/ruffle/android/src/pacing.rs"]
mod pacing;
