//! Inspect the upgrade response before handing the stream to yawc. Its client
//! builder does not expose the selected subprotocol or extension headers.

use std::error::Error;
#[cfg(any(feature = "tls", feature = "rustls-tls-native-roots"))]
use std::sync::Arc;

use http_body_util::Empty;
use hyper::body::Bytes;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::upgrade::Upgraded;
use hyper::{StatusCode, Uri};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::handshake::derive_accept_key;
use yawc::{MaybeTlsStream, Role, WebSocket};

use crate::{Options, tungstenite_common::into_requester};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(super) async fn connect(url: &str, options: Options) -> Result<WebSocket<TokioIo<Upgraded>>> {
    // yawc uses exclusive limits, including during inflation and reassembly.
    let limit = options.max_incoming_frame_size.saturating_add(1);
    let config = yawc::Options::default()
        .with_limits(limit, limit)
        .with_low_latency_compression()
        .with_utf8();
    let mut request = into_requester(url.parse()?, options).into_client_request()?;
    let headers = request.headers_mut();
    let key = headers
        .get(header::SEC_WEBSOCKET_KEY)
        .ok_or("Missing WebSocket key")?;
    let accept = derive_accept_key(key.as_bytes());
    let protocols = headers.get(header::SEC_WEBSOCKET_PROTOCOL).cloned();
    headers.insert(
        header::SEC_WEBSOCKET_EXTENSIONS,
        HeaderValue::from_static(
            "permessage-deflate; client_no_context_takeover; server_no_context_takeover",
        ),
    );

    let stream = transport(request.uri()).await?;
    *request.uri_mut() = request
        .uri()
        .path_and_query()
        .ok_or("Missing path")?
        .clone()
        .into();
    let (mut client, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        // The request and upgrade futures report connection failures to the caller.
        let _result = connection.with_upgrades().await;
    });
    let mut response = client
        .send_request(request.map(|()| Empty::<Bytes>::new()))
        .await?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!("WebSocket upgrade failed ({})", response.status()).into());
    }
    let headers = response.headers();
    if !headers
        .get(header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
        || !headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        || headers
            .get(header::SEC_WEBSOCKET_ACCEPT)
            .is_none_or(|v| v != accept.as_str())
    {
        return Err("Invalid WebSocket upgrade".into());
    }
    let mut selected = headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter();
    match (protocols, selected.next()) {
        (None, None) => {}
        (Some(offered), Some(protocol))
            if selected.next().is_none()
                && offered.to_str()?.split(',').any(|p| p.trim() == protocol) => {}
        _ => return Err("Invalid WebSocket subprotocol".into()),
    }
    let upgrade = hyper::upgrade::on(&mut response);
    let extensions = deflate(response.headers())?;
    let io = upgrade.await?;
    Ok(WebSocket::from_stream_with_extensions(
        TokioIo::new(io),
        Role::Client,
        extensions,
        config,
    )?)
}

fn deflate(headers: &HeaderMap) -> Result<Option<&str>> {
    let mut values = headers.get_all(header::SEC_WEBSOCKET_EXTENSIONS).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let value = value.to_str()?;
    let mut parts = value.split(';').map(str::trim);
    if values.next().is_some() || parts.next() != Some("permessage-deflate") {
        return Err("Unexpected WebSocket extension".into());
    }
    let mut seen = Vec::new();
    for part in parts {
        let name = match part {
            "server_no_context_takeover" | "client_no_context_takeover" => part,
            _ => {
                let (name, bits) = part.split_once('=').ok_or("Invalid deflate parameter")?;
                if name.trim() != "server_max_window_bits"
                    || !(8..=15).contains(&bits.trim().parse::<u8>()?)
                {
                    return Err("Unsupported deflate parameter".into());
                }
                name.trim()
            }
        };
        if seen.contains(&name) {
            return Err("Duplicate deflate parameter".into());
        }
        seen.push(name);
    }
    Ok(Some(value))
}

async fn transport(uri: &Uri) -> Result<MaybeTlsStream<TcpStream>> {
    let host = uri.host().ok_or("Missing host")?.trim_matches(['[', ']']);
    match uri.scheme_str() {
        Some("ws") => Ok(TcpStream::connect((host, uri.port_u16().unwrap_or(80)))
            .await?
            .into()),
        #[cfg(any(feature = "tls", feature = "rustls-tls-native-roots"))]
        Some("wss") => {
            use tokio_rustls::{
                TlsConnector,
                rustls::{
                    ClientConfig, RootCertStore, crypto::CryptoProvider, pki_types::ServerName,
                },
            };

            let mut roots = RootCertStore::empty();
            #[cfg(feature = "rustls-tls-native-roots")]
            {
                let certificates =
                    tokio::task::spawn_blocking(rustls_native_certs::load_native_certs).await?;
                roots.add_parsable_certificates(certificates.certs);
            }
            #[cfg(feature = "tls")]
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = CryptoProvider::get_default().cloned();
            #[cfg(feature = "rustls_ring")]
            let provider =
                provider.or_else(|| Some(Arc::new(rustls::crypto::ring::default_provider())));
            let config = ClientConfig::builder_with_provider(
                provider.ok_or("Enable rustls_ring or install a rustls crypto provider")?,
            )
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
            let connector = TlsConnector::from(Arc::new(config));
            let name = ServerName::try_from(host.to_owned())?;
            let tcp = TcpStream::connect((host, uri.port_u16().unwrap_or(443))).await?;
            Ok(connector.connect(name, tcp).await?.into())
        }
        #[cfg(not(any(feature = "tls", feature = "rustls-tls-native-roots")))]
        Some("wss") => Err("TLS support is disabled".into()),
        _ => Err("Expected ws or wss URL".into()),
    }
}
