use super::*;

#[test]
fn empty_native_store_is_rejected_without_loader_errors() {
    let error = builder_from_native_roots(CertificateResult::default())
        .expect_err("empty native store must not fall back to bundled roots only");
    let ProviderHttpError::UnusableNativeRoots { errors } = &error else {
        panic!("unexpected error: {error}");
    };
    assert!(errors.0.is_empty());
    assert_eq!(
        error.to_string(),
        "native system trust store contained no usable certificates: no loader errors were reported"
    );
}

#[test]
fn unusable_native_store_preserves_and_displays_loader_errors() {
    let mut roots = CertificateResult::default();
    roots.errors.push(rustls_native_certs::Error {
        context: "failed to load certificate file",
        kind: rustls_native_certs::ErrorKind::Io {
            inner: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied"),
            path: "/private/cert.pem".into(),
        },
    });
    roots.errors.push(rustls_native_certs::Error {
        context: "failed to load certificate directory",
        kind: rustls_native_certs::ErrorKind::Io {
            inner: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
            path: "/private/certs".into(),
        },
    });

    let error = builder_from_native_roots(roots)
        .expect_err("native store with only loader errors must be rejected");
    let ProviderHttpError::UnusableNativeRoots { errors } = &error else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(errors.0.len(), 2);
    assert_eq!(
        std::error::Error::source(errors)
            .expect("first loader error remains in the source chain")
            .to_string(),
        "failed to load certificate file: access denied at '/private/cert.pem'"
    );
    assert_eq!(
        error.to_string(),
        "native system trust store contained no usable certificates: 2 entries failed to load: failed to load certificate file: access denied at '/private/cert.pem'; failed to load certificate directory: missing at '/private/certs'"
    );
}
