fn main() {
    let code = std::panic::catch_unwind(quotapacer_bridge::run_cli).unwrap_or(0);
    std::process::exit(code);
}
