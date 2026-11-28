// Ported from Butters (MIT, github.com/KenKaiii/butters @ 271f33c, (c) 2026 KenKai): engine and safety rules unchanged.
// Butters' audited libc/objc calls carry SAFETY comments; it lints with default clippy only.
#![allow(unsafe_code)]
#![allow(clippy::pedantic)]

pub mod actions;
pub mod alerts;
pub mod app;
pub mod deepclean;
pub mod docker_activity;
pub mod engine;
pub mod log;
pub mod platform;
pub mod sampler;
pub mod services;
pub mod settings;
pub mod trends;
