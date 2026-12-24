//! `harnesstap` and `ht`: the command line.

mod front_end;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    front_end::run(&argv)
}
