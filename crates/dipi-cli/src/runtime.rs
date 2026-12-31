use crate::cli::CliArgs;
use dipi_hub::runtime::SetupOutput;
use std::path::PathBuf;

/// Thin compatibility wrapper for embedded CLI modes; all session setup logic
/// lives in `dipi-hub` so serve and embedded modes share one implementation.
pub async fn setup(args: &CliArgs, cwd: PathBuf) -> Result<SetupOutput, String> {
    dipi_hub::runtime::setup(args, cwd).await
}
