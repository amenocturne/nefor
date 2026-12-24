//! Everything here is seen from outside: what the program asks a fake service, and what it
//! writes. Nothing leaves this machine, and each program has a data folder of its own.

mod heard;
mod library;
mod login;
mod plan;
mod program;
mod retries;
mod running;
mod sent;
