use std::time::Duration;

use reqwest::{Certificate, Client, ClientBuilder};
use rustls_native_certs::CertificateResult;
use rustls_pki_types::CertificateDer;

#[derive(Debug, thiserror::Error)]
pub enum ProviderHttpError {
    #[error("native system trust store contained no usable certificates: {errors}")]
    UnusableNativeRoots {
        #[source]
        errors: NativeRootErrors,
    },
    #[error("native system trust store certificate could not be added to the HTTPS client: {0}")]
    InvalidNativeRoot(#[source] reqwest::Error),
    #[error("provider HTTPS client could not be built: {0}")]
    ClientBuild(#[source] reqwest::Error),
}

#[derive(Debug)]
pub struct NativeRootErrors(Vec<rustls_native_certs::Error>);

impl std::error::Error for NativeRootErrors {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.first().map(|error| error as _)
    }
}

impl std::fmt::Display for NativeRootErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.as_slice() {
            [] => f.write_str("no loader errors were reported"),
            [error] => write!(f, "one entry failed to load: {error}"),
            errors => {
                write!(f, "{} entries failed to load: ", errors.len())?;
                for (index, error) in errors.iter().enumerate() {
                    if index > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{error}")?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeRootReport {
    pub loaded: usize,
    pub rejected: usize,
}

/// Builds a provider HTTP client with bundled public roots plus the platform trust store.
///
/// Reject an empty native trust store rather than silently falling back to public roots;
/// report individual load errors when other native roots can still be used.
pub fn client_builder() -> Result<(ClientBuilder, NativeRootReport), ProviderHttpError> {
    builder_from_native_roots(rustls_native_certs::load_native_certs())
}

/// The HTTP client a provider asks its service with. It gives up connecting after
/// `connect_within`.
pub fn client(connect_within: Duration) -> Result<Client, ProviderHttpError> {
    let (builder, roots) = client_builder()?;
    tracing::info!(
        native_roots = roots.loaded,
        rejected_native_roots = roots.rejected,
        "provider HTTPS trust initialized"
    );
    builder
        .connect_timeout(connect_within)
        .build()
        .map_err(ProviderHttpError::ClientBuild)
}

fn builder_from_native_roots(
    roots: CertificateResult,
) -> Result<(ClientBuilder, NativeRootReport), ProviderHttpError> {
    let report = NativeRootReport {
        loaded: roots.certs.len(),
        rejected: roots.errors.len(),
    };
    if roots.certs.is_empty() {
        return Err(ProviderHttpError::UnusableNativeRoots {
            errors: NativeRootErrors(roots.errors),
        });
    }

    if report.rejected > 0 {
        tracing::warn!(
            loaded = report.loaded,
            rejected = report.rejected,
            "loaded system trust roots with rejected entries"
        );
    } else {
        tracing::debug!(loaded = report.loaded, "loaded system trust roots");
    }

    let builder = add_native_roots(reqwest::Client::builder(), roots.certs)?;
    Ok((builder, report))
}

/// Adds already-loaded native roots without disabling reqwest's bundled WebPKI roots.
/// This is public so provider-independent transport tests can exercise the trust boundary.
#[doc(hidden)]
pub fn add_native_roots(
    mut builder: ClientBuilder,
    roots: Vec<CertificateDer<'static>>,
) -> Result<ClientBuilder, ProviderHttpError> {
    for root in roots {
        let certificate =
            Certificate::from_der(root.as_ref()).map_err(ProviderHttpError::InvalidNativeRoot)?;
        builder = builder.add_root_certificate(certificate);
    }
    Ok(builder)
}

pub fn reqwest_error_detail(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut parts = vec![err.to_string()];
    if err.is_timeout() {
        parts.push("timeout=true".into());
    }
    if err.is_connect() {
        parts.push("connect=true".into());
    }
    if err.is_decode() {
        parts.push("decode=true".into());
    }
    if let Some(status) = err.status() {
        parts.push(format!("status={status}"));
    }

    let mut source = err.source();
    while let Some(err) = source {
        parts.push(format!("source: {err}"));
        source = err.source();
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests;
