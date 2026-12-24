//! What is said about servers that cannot prove who they are.

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, date_time_ymd};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use spook_net::{Client, Distrust, Error, Request, Url, trust_only};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const HOST: &str = "a.localhost";

fn issuer(name: &str) -> (Vec<u8>, Issuer<'static, KeyPair>) {
    let mut params = CertificateParams::new([]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    let key = KeyPair::generate().unwrap();
    let certificate = params.self_signed(&key).unwrap().der().to_vec();
    (certificate, Issuer::new(params, key))
}

/// Starts a server with a certificate, and says what became of a visit.
fn visit(certificate: Vec<u8>, key: &KeyPair) -> Error {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(certificate)],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let (sender, port) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            sender.send(listener.local_addr().unwrap().port()).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                // Nobody gets as far as to ask for something.
                assert!(TlsAcceptor::from(Arc::new(config.clone())).accept(stream).await.is_err());
            }
        });
    });
    let url = Url::parse(&format!("https://{HOST}:{}/", port.recv().unwrap())).unwrap();
    Client::default().fetch(&Request::get(url.clone(), url)).unwrap_err()
}

#[test]
fn what_is_wrong_with_a_certificate_is_known() {
    let (trusted, issuer_of_most) = issuer("Trusted");
    let (_, stranger) = issuer("Stranger");
    let (_, forger) = issuer("Trusted");
    trust_only(&trusted, Vec::new());
    let signed = |name: &str, years: (i32, i32), issuer: &Issuer<KeyPair>| {
        let mut params = CertificateParams::new([name.to_owned()]).unwrap();
        params.not_before = date_time_ymd(years.0, 1, 1);
        params.not_after = date_time_ymd(years.1, 1, 1);
        let key = KeyPair::generate().unwrap();
        let certificate = params.signed_by(&key, issuer).unwrap().der().to_vec();
        match visit(certificate, &key) {
            Error::Insecure(why, _) => why,
            error => panic!("{error:?}"),
        }
    };
    let now = (2020, 2090);
    assert_eq!(signed(HOST, (2010, 2020), &issuer_of_most), Distrust::Expired);
    assert_eq!(signed(HOST, (2089, 2090), &issuer_of_most), Distrust::NotYetValid);
    assert_eq!(signed("dns.example", now, &issuer_of_most), Distrust::WrongName);
    assert_eq!(signed(HOST, now, &stranger), Distrust::UnknownIssuer);
    assert_eq!(signed(HOST, now, &forger), Distrust::UnknownIssuer);
    // Some servers sign their own, as if they were an authority.
    let mut params = CertificateParams::new([HOST.to_owned()]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let own = visit(params.self_signed(&key).unwrap().der().to_vec(), &key);
    assert!(matches!(own, Error::Insecure(Distrust::UnknownIssuer, _)), "{own:?}");
}
