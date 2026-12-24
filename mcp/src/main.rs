use std::env;
use std::io;
use std::process::ExitCode;

use ps5_input_mcp::config::TargetRegistry;
use ps5_input_mcp::mcp::McpServer;
use ps5_input_protocol::VERSION;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("ps5-input-mcp {VERSION}");
        return ExitCode::SUCCESS;
    }

    let registry = match TargetRegistry::from_env() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ps5-input-mcp configuration error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let server = McpServer::new(registry);
    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(e) = server.run_stdio(stdin.lock(), stdout.lock()) {
        eprintln!("ps5-input-mcp runtime error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
