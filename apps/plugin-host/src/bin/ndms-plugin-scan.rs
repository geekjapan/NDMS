// SPDX-License-Identifier: AGPL-3.0-only

fn main() -> std::process::ExitCode {
    if let Err(error) = ndms_plugin_host::run_scanner() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
