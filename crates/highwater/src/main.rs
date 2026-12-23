use std::process::ExitCode;

fn main() -> ExitCode {
    // The shim is started once per run and must stay tiny, so it bypasses the CLI parser.
    #[cfg(target_os = "linux")]
    if let Some(code) = highwater::platform::linux::shim::main_if_shim() {
        return code;
    }
    highwater::cli::main()
}
