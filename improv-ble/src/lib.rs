#![cfg(target_os = "linux")]
#![deny(unsafe_code)]

pub mod backend;
pub mod gate;
pub mod notice;
pub mod service;
pub mod sys;
