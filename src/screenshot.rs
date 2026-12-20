//! Screen capture through the XDG Desktop Portal (`org.freedesktop.portal.Screenshot`).
//!
//! The portal writes a PNG into the user's Pictures directory and returns a
//! `file://` URI. We read it into memory, delete the temporary file and
//! decode it into an [`RgbaImage`].

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::MatchRule;

use crate::image::decode_png;
pub use crate::image::{load_png, RgbaImage};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

/// How long to wait for the portal response before giving up.
pub const PORTAL_TIMEOUT: Duration = Duration::from_secs(10);

/// Capture the full screen via the desktop portal.
pub fn capture_screen() -> Result<RgbaImage, String> {
    let conn =
        Connection::session().map_err(|e| format!("failed to connect to session D-Bus: {e}"))?;

    let unique = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection has no unique name".to_string())?
        .to_string();
    let sender = unique.trim_start_matches(':').replace('.', "_");
    let token = format!(
        "stc{}_{}",
        std::process::id(),
        crate::timeutil::unix_nanos()
    );
    let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");

    // Subscribe to the expected Response signal *before* invoking Screenshot.
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(PORTAL_BUS)
        .map_err(|e| format!("invalid match rule sender: {e}"))?
        .interface(REQUEST_IFACE)
        .map_err(|e| format!("invalid match rule interface: {e}"))?
        .member("Response")
        .map_err(|e| format!("invalid match rule member: {e}"))?
        .path(request_path.as_str())
        .map_err(|e| format!("invalid match rule path: {e}"))?
        .build();
    let mut iter = MessageIterator::for_match_rule(rule, &conn, Some(8))
        .map_err(|e| format!("failed to subscribe to portal response: {e}"))?;

    let (tx, rx) = mpsc::channel::<Result<(u32, HashMap<String, OwnedValue>), String>>();
    let expected_path = request_path.clone();
    let reader = thread::spawn(move || {
        for msg in iter.by_ref() {
            let msg = match msg {
                Ok(m) => m,
                Err(e) => {
                    let _ = tx.send(Err(format!(
                        "D-Bus error while waiting for screenshot: {e}"
                    )));
                    return;
                }
            };
            let path = msg.header().path().map(|p| p.to_string());
            if path.as_deref() != Some(expected_path.as_str()) {
                continue;
            }
            let body = msg.body();
            let parsed = body.deserialize::<(u32, HashMap<String, OwnedValue>)>();
            match parsed {
                Ok(v) => {
                    let _ = tx.send(Ok(v));
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("failed to decode portal response: {e}")));
                }
            }
            return;
        }
        let _ = tx.send(Err("portal response stream ended unexpectedly".to_string()));
    });

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("interactive", Value::from(false));
    let reply = match conn.call_method(
        Some(PORTAL_BUS),
        PORTAL_PATH,
        Some(SCREENSHOT_IFACE),
        "Screenshot",
        &("", options),
    ) {
        Ok(r) => r,
        Err(e) => {
            // Do not join the reader here: the iterator may still be blocked
            // waiting for D-Bus traffic; closing the connection and detaching
            // the thread avoids a hang on portal failures.
            let _ = conn.close();
            drop(reader);
            return Err(format!("portal Screenshot call failed: {e}"));
        }
    };

    let reply_path: (OwnedObjectPath,) = match reply.body().deserialize() {
        Ok(v) => v,
        Err(e) => {
            let _ = conn.close();
            drop(reader);
            return Err(format!("failed to decode portal reply: {e}"));
        }
    };
    if reply_path.0.as_str() != request_path {
        let _ = conn.close();
        drop(reader);
        return Err(format!(
            "unexpected portal request path: got {}, expected {request_path}",
            reply_path.0.as_str()
        ));
    }

    let response = rx.recv_timeout(PORTAL_TIMEOUT);
    let _ = conn.close();
    let (code, mut results) = match response {
        Ok(v) => {
            // The reader returns right after sending its result, so joining is
            // bounded once a message (or error) has arrived.
            let _ = reader.join();
            v?
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // The reader thread may be blocked inside the message iterator;
            // detach it instead of joining so timeout always returns promptly.
            drop(reader);
            return Err(format!(
                "timed out after {}s waiting for the screenshot portal",
                PORTAL_TIMEOUT.as_secs()
            ));
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = reader.join();
            return Err("screenshot portal response channel disconnected".into());
        }
    };

    if code != 0 {
        return Err(match code {
            1 => "screenshot cancelled by user".to_string(),
            other => format!("screenshot portal failed with response code {other}"),
        });
    }

    let uri_value = results
        .remove("uri")
        .ok_or_else(|| "screenshot portal response did not contain a uri".to_string())?;
    let uri =
        String::try_from(uri_value).map_err(|e| format!("invalid uri in portal response: {e}"))?;
    let path = uri_to_path(&uri)?;

    let bytes = fs::read(&path)
        .map_err(|e| format!("failed to read screenshot {}: {e}", path.display()))?;
    // The portal's PNG is a temporary file; always remove it after reading.
    let _ = fs::remove_file(&path);
    decode_png(&bytes)
}

/// Convert a `file://` URI returned by the portal into a local path.
pub fn uri_to_path(uri: &str) -> Result<PathBuf, String> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| format!("unsupported screenshot URI (not file://): {uri}"))?;
    let path_part = if let Some(p) = rest.strip_prefix('/') {
        format!("/{p}")
    } else if let Some(p) = rest.strip_prefix("localhost/") {
        format!("/{p}")
    } else {
        return Err(format!("unsupported screenshot URI host: {uri}"));
    };
    let decoded = percent_decode(&path_part);
    let decoded = String::from_utf8(decoded)
        .map_err(|_| format!("screenshot URI is not valid UTF-8: {uri}"))?;
    Ok(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_decoding_handles_percent_escapes_and_cyrillic() {
        let p = uri_to_path(
            "file:///home/user/%D0%98%D0%B7%D0%BE%D0%B1%D1%80%D0%B0%D0%B6%D0%B5%D0%BD%D0%B8%D1%8F/Screenshot-2.png",
        )
        .unwrap();
        assert_eq!(p, PathBuf::from("/home/user/Изображения/Screenshot-2.png"));
        assert_eq!(
            uri_to_path("file://localhost/tmp/a%20b.png").unwrap(),
            PathBuf::from("/tmp/a b.png")
        );
        assert!(uri_to_path("https://example.com/x.png").is_err());
        assert_eq!(percent_decode("a+b%2"), b"a+b%2".to_vec());
    }
}
