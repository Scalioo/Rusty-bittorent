use crate::torrent::*;
use anyhow::Context;
pub use peers::Peers;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TrackerReq {
    pub peer_id: String,
    pub port: u16,
    pub uploaded: usize,
    pub downloaded: usize,
    pub left: usize,
    pub compact: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TrackerRes {
    pub interval: usize,
    pub peers: Peers,
}

impl TrackerRes {
    pub async fn discover_peers(t: &Torrent) -> anyhow::Result<TrackerRes> {
        let req: TrackerReq = TrackerReq {
            peer_id: "1".repeat(20),
            port: 6882,
            uploaded: 0,
            downloaded: 0,
            left: t.get_length(),
            compact: 1,
        };
        let params = serde_urlencoded::to_string(req).context("idk go debug")?;
        let info_hash = t.get_info_hash();
        let tracker_url = format!(
            "{}?{}&info_hash={}",
            t.announce,
            params,
            &urlencode(&info_hash)
        );
        let response = reqwest::get(tracker_url).await.context("query tracker")?;
        let response = response.bytes().await.context("fetch tracker response")?;
        let response: TrackerRes =
            serde_bencode::from_bytes(&response).context("parse tracker response")?;
        Ok(response)
    }
}
mod peers {
    use serde::de::{self, Deserialize, Deserializer, Visitor};
    use serde::ser::{Serialize, Serializer};
    use std::fmt;
    use std::net::{Ipv4Addr, SocketAddrV4};
    #[derive(Debug, Clone)]
    pub struct Peers(pub Vec<SocketAddrV4>);
    struct PeersVisitor;

    impl<'de> Visitor<'de> for PeersVisitor {
        type Value = Peers;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a byte string whose length is a 6")
        }

        fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if v.len() % 6 != 0 {
                return Err(E::custom(format!("length is {}", v.len())));
            }

            // TODO: use array_chunks when stable

            Ok(Peers(
                v.chunks_exact(6)
                    .map(|chunked| {
                        SocketAddrV4::new(
                            Ipv4Addr::new(chunked[0], chunked[1], chunked[2], chunked[3]),
                            u16::from_be_bytes([chunked[4], chunked[5]]),
                        )
                    })
                    .collect(),
            ))
        }
    }

    impl<'de> Deserialize<'de> for Peers {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_bytes(PeersVisitor)
        }
    }
    impl Serialize for Peers {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            let mut whole = Vec::with_capacity(6 * self.0.len());
            for p in &self.0 {
                whole.extend(p.ip().octets());
                whole.extend(p.port().to_be_bytes());
            }
            serializer.serialize_bytes(&whole)
        }
    }
}
pub fn urlencode(t: &[u8; 20]) -> String {
    let mut encoded = String::with_capacity(3 * t.len());
    for &byte in t {
        encoded.push('%');
        encoded.push_str(&hex::encode(&[byte]));
    }
    encoded
}
