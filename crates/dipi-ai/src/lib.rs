use std::sync::Once;

static CRYPTO_PROVIDER: Once = Once::new();

/// Install rustls' ring `CryptoProvider` as the process-wide default once.
/// Required by reqwest's `rustls-no-provider` feature.
pub fn install_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub mod api;
pub mod errors;
pub mod models;
pub mod redact;
pub mod types;
pub mod util;

pub use api::{EventSink, StreamRequest, stream_model};
pub use errors::ProviderError;
pub use models::{builtin_models, provider_env_vars};
pub use types::*;
