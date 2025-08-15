use anyhow::Context;
use bittorrent::handshake::*;
use bittorrent::torrent::{self, Torrent};
use bittorrent::tracker::*;
use clap::{Parser, Subcommand};
use futures_util::{SinkExt, StreamExt};
use serde_json;
use sha1::{Digest, Sha1};
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

#[derive(Subcommand, Debug)]
enum Command {
    Decode {
        value: String,
    },
    Info {
        torrent: PathBuf,
    },
    Peer {
        torrent: PathBuf,
    },
    Handshake {
        torrent: PathBuf,
        peer: String,
    },
    Piece {
        #[arg(short)]
        output: PathBuf,
        torrent: PathBuf,
        piece: usize,
    },
    Download {
        #[arg(short)]
        output: PathBuf,
        torrent: PathBuf,
    },
}

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    match args.command {
        Command::Decode { value } => {
            let decoded_value = decode_bencoded_value(&value);
            println!("{}", decoded_value.0.to_string());
        }
        Command::Info { torrent } => {
            let t: Torrent = Torrent::read(torrent).context("Failed Parsing torrent ")?;
            let info_hash = t.get_info_hash();
            println!("{:?}", t.file_tree());
            println!("Info Hash: {}", hex::encode(&info_hash));
            println!("Piece Length: {}", t.info.plength);

            for hsh in t.info.pieces.0 {
                println!("{}", hex::encode(&hsh))
            }
        }
        Command::Peer { torrent } => {
            let t: Torrent = Torrent::read(torrent).context("Failed Parsing torrent ")?;
            let response = TrackerRes::discover_peers(&t)
                .await
                .context("smth went wrong requesting tracker")?;
            for peer in &response.peers.0 {
                println!("{}:{}", peer.ip(), peer.port());
            }
        }
        Command::Handshake { torrent, peer } => {
            let t: Torrent = Torrent::read(torrent).context("Failed Parsing torrent ")?;
            let info_hash = t.get_info_hash();
            setup_handshake(info_hash, peer)
                .await
                .context("Cldnt setup handshake")?;
        }
        Command::Piece {
            output,
            torrent,
            piece: pc,
        } => {
            let t: Torrent = Torrent::read(torrent).context("Failed Parsing torrent ")?;
            let response = TrackerRes::discover_peers(&t)
                .await
                .context("smth went wrong requesting tracker")?;
            let peer = response.peers.0[0];
            let info_hash = t.get_info_hash();
            let stream = setup_handshake(info_hash, peer.to_string())
                .await
                .context("Cldnt setup handshake")?;

            let mut stream = Framed::new(stream, MessageFramer);
            let bitfield = stream
                .next()
                .await
                .unwrap()
                .context("peer message was invalid")?;
            assert_eq!(bitfield.tag, MessageTag::Bitfield);
            stream
                .send(Message {
                    tag: MessageTag::Interested,
                    payload: Vec::new(),
                })
                .await
                .context("sending intersted went wrong")?;
            let unchoked = stream
                .next()
                .await
                .unwrap()
                .context(" message was invalid")?;

            assert_eq!(unchoked.tag, MessageTag::Unchoke);
            let length = if let torrent::Keys::SingleFile { length } = t.info.keys {
                length
            } else {
                todo!();
            };
            let piece_hash = &t.info.pieces.0[pc];
            let piece_size = if pc == t.info.pieces.0.len() - 1 {
                let md = length % t.info.plength;
                if md == 0 { t.info.plength } else { md }
            } else {
                t.info.plength
            };
            let nblocks = (piece_size + (BLOCK_MAX - 1)) / BLOCK_MAX;
            let mut all_blocks: Vec<u8> = Vec::with_capacity(piece_size);
            for block in 0..nblocks {
                let block_size = if block == nblocks - 1 {
                    let md = piece_size % BLOCK_MAX;
                    if md == 0 { BLOCK_MAX } else { md }
                } else {
                    BLOCK_MAX
                };
                println!("{}", block);
                let request =
                    Request::new(pc as u32, (block * BLOCK_MAX) as u32, block_size as u32);
                let request_bytes = Vec::from(request.as_vec());

                stream
                    .send(Message {
                        tag: MessageTag::Request,
                        payload: request_bytes,
                    })
                    .await
                    .context("send request for block")?;

                let piece = stream
                    .next()
                    .await
                    .expect("peer always sends a piece")
                    .context("peer message was invalid")?;
                assert_eq!(piece.tag, MessageTag::Piece);
                assert!(!piece.payload.is_empty());
                let piece = Piece::from_bytes(&piece.payload[..])
                    .expect("always get all Piece response fields from peer");
                assert_eq!(piece.index as usize, pc);
                assert_eq!(piece.begin as usize, block * BLOCK_MAX);
                assert_eq!(piece.block.len(), block_size);
                all_blocks.extend(piece.block);
            }

            assert_eq!(all_blocks.len(), piece_size);

            let mut hasher = Sha1::new();
            hasher.update(&all_blocks);
            let hash: [u8; 20] = hasher
                .finalize()
                .try_into()
                .expect("GenericArray<_, 20> == [_; 20]");

            assert_eq!(&hash, piece_hash);

            tokio::fs::write(&output, &all_blocks)
                .await
                .context("write out downloaded piece")?;
            println!("Piece {pc} downloaded to {}.", output.display());
        }
        Command::Download { output: _, torrent } => {
            let _t: Torrent = Torrent::read(torrent).context("Failed Parsing torrent ")?;
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn parse_torrent(torrent: &PathBuf) -> anyhow::Result<Torrent> {
    let dot_torrent = std::fs::read(torrent).context("read torrent file")?;
    let t: Torrent = serde_bencode::from_bytes(&dot_torrent).context("parse torrent file")?;
    Ok(t)
}

#[allow(dead_code)]
async fn discover_peers(t: &Torrent, req: &TrackerReq) -> anyhow::Result<TrackerRes> {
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

async fn setup_handshake(info_hash: [u8; 20], peer: String) -> anyhow::Result<TcpStream> {
    let tcphandshake: TcpHandshake = TcpHandshake::new(info_hash, *b"11111111111111111111");
    let mut stream = TcpStream::connect(peer)
        .await
        .context("Peer should be : <peer_ip:peer_port>")?;
    stream.write_all(&tcphandshake.to_bytes()).await?;
    let mut buf = [0u8; HANDSHAKE_LEN];
    stream.read_exact(&mut buf).await?;
    Ok(stream)
}

#[allow(dead_code)]
fn decode_bencoded_value(encoded_value: &str) -> (serde_json::Value, &str) {
    match encoded_value.chars().next().unwrap() {
        'i' => {
            if let Some((value, rest)) =
                encoded_value
                    .split_at(1)
                    .1
                    .split_once('e')
                    .and_then(|(temp, rest)| {
                        let value: i64 = temp.parse().ok()?;
                        Some((value, rest))
                    })
            {
                return (value.into(), rest);
            }
        }

        'd' => {
            let mut output = serde_json::Map::new();
            let mut rest = encoded_value.split_at(1).1;
            while !rest.starts_with('e') {
                let (tmp, rem) = decode_bencoded_value(rest);
                let key = match tmp {
                    serde_json::Value::String(tmp) => tmp,
                    _ => {
                        panic!("Key must be String")
                    }
                };
                let (value, tmp) = decode_bencoded_value(rem);
                output.insert(key, value);
                rest = tmp;
            }
            return (output.into(), &rest[1..]);
        }

        'l' => {
            let mut output = Vec::new();
            let mut rest = encoded_value.split_at(1).1;
            while !rest.starts_with('e') {
                let found = decode_bencoded_value(rest);
                output.push(found.0);
                rest = found.1;
            }
            return (output.into(), &rest[1..]);
        }
        '0'..'9' => {
            if let Some((len, value)) = encoded_value.split_once(':').and_then(|(temp, text)| {
                let len: usize = temp.parse().ok()?;
                Some((len, text))
            }) {
                return (value[..len].to_string().into(), &value[len..]);
            }
        }
        _ => {}
    }
    panic!("Unhandled encoded value: {}", encoded_value)
}
