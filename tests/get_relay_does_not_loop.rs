//! A GET that we pass on must come to an end.
//!
//! On 2026-12-21 two nodes sent GETs for the same two pieces of content back and
//! forth without pause. Neither had the content, but each had once been told that
//! the other did, so each passed every request on to the other. The log of one
//! grew by several megabytes a second.
//!
//! The peers here are plain connections on 127.0.0.1; no node is started.

use std::sync::Arc;
use std::time::Duration;

use swimchain::content::chunking::ChunkedContentStore;
use swimchain::content::retrieval::{ContentRetrievalConfig, ContentRetrievalManager};
use swimchain::network::messages::IHavePayload;
use swimchain::network::{NetworkContext, NetworkMode};
use swimchain::node::metrics::NodeMetrics;
use swimchain::node::{MessageRouter, PeerConnection, PeerConnectionPool};
use swimchain::storage::blob::BlobStore;
use swimchain::types::constants::{MSG_GET, MSG_NOTFOUND_CONTENT};
use swimchain::types::network::{MessageEnvelope, MessageType};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

const HASH: [u8; 32] = [0xAE; 32];
const FORK_ID: [u8; 32] = [0u8; 32];
const A: [u8; 32] = [0xA1; 32];
const B: [u8; 32] = [0xB2; 32];
const C: [u8; 32] = [0xC3; 32];

struct Node {
    _dir: TempDir,
    router: MessageRouter,
    pool: Arc<PeerConnectionPool>,
    content: Arc<ContentRetrievalManager>,
}

impl Node {
    fn new() -> Self {
        NetworkContext::set_mode(NetworkMode::Regtest);
        let dir = tempfile::tempdir().unwrap();
        let blobs = Arc::new(BlobStore::new(dir.path().join("blobs")).unwrap());
        let chunks = Arc::new(ChunkedContentStore::new(
            BlobStore::new(dir.path().join("chunks")).unwrap(),
        ));
        let content = Arc::new(ContentRetrievalManager::new(
            blobs,
            chunks,
            ContentRetrievalConfig::default(),
        ));
        let pool = Arc::new(PeerConnectionPool::new());
        let router = MessageRouter::builder()
            .metrics(Arc::new(NodeMetrics::new()))
            .content_retrieval(content.clone())
            .connection_pool(pool.clone())
            .build();
        Self {
            _dir: dir,
            router,
            pool,
            content,
        }
    }

    /// Connect a peer; returns its end of the connection.
    async fn connect(&self, id: [u8; 32]) -> PeerConnection {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let far = TcpStream::connect(listener.local_addr().unwrap());
        let (near, far) = tokio::join!(listener.accept(), far);
        self.pool.add(near.unwrap().0, id, true).await;
        PeerConnection::new(far.unwrap(), id, true)
    }

    /// `peer` once told us that it has the content.
    fn has(&self, peer: [u8; 32]) {
        self.content
            .on_i_have(&IHavePayload::with_provider(HASH, peer), peer);
    }

    async fn get(&self, from: [u8; 32]) -> Option<(u8, Vec<u8>)> {
        self.router
            .route(&from, MSG_GET, &FORK_ID, &HASH)
            .await
            .unwrap()
    }
}

async fn next(peer: &PeerConnection) -> Option<MessageEnvelope> {
    tokio::time::timeout(Duration::from_millis(300), peer.recv())
        .await
        .ok()
        .and_then(|r| r.unwrap())
}

#[tokio::test]
async fn a_get_is_never_passed_back_to_the_peer_that_sent_it() {
    let node = Node::new();
    let a = node.connect(A).await;
    node.has(A);

    let answer = node.get(A).await.expect("an answer, not a relay");
    assert_eq!(answer.0, MSG_NOTFOUND_CONTENT);
    assert!(next(&a).await.is_none(), "the GET went back to its sender");
}

/// Two nodes that each believe the other has the content, as seen live.
#[tokio::test]
async fn two_nodes_that_point_at_each_other_stop() {
    let (one, two) = (Node::new(), Node::new());
    let at_two = one.connect(B).await; // what node one sends to node two
    let at_one = two.connect(A).await; // what node two sends to node one
    one.has(B);
    two.has(A);

    // Somebody asks node one.
    one.connect(C).await;
    assert!(one.get(C).await.is_none(), "relayed");
    let mut sent = 0;
    while let Some(m) = next(&at_two).await {
        sent += 1;
        assert!(sent < 5, "the GET goes round and round");
        assert_eq!(m.message_type, MessageType::Get);
        if let Some((kind, payload)) = two.get(A).await {
            one.router
                .route(&B, kind, &FORK_ID, &payload)
                .await
                .unwrap();
        }
        while next(&at_one).await.is_some() {
            if let Some((kind, payload)) = one.get(B).await {
                two.router
                    .route(&A, kind, &FORK_ID, &payload)
                    .await
                    .unwrap();
            }
        }
    }
    assert_eq!(sent, 1);
}

/// A third node, so that no GET ever goes straight back: one relay at a time.
#[tokio::test]
async fn a_get_already_under_way_is_not_passed_on_again() {
    let node = Node::new();
    let (_a, b, _c) = (
        node.connect(A).await,
        node.connect(B).await,
        node.connect(C).await,
    );
    node.has(B);
    for asker in [A, C, A, C, A] {
        assert!(node.get(asker).await.is_none());
    }
    assert_eq!(next(&b).await.unwrap().message_type, MessageType::Get);
    assert!(next(&b).await.is_none(), "the same GET was passed on twice");
}

/// The useful case must keep working: the answer reaches everyone who asked.
#[tokio::test]
async fn the_answer_to_a_relayed_get_reaches_all_who_asked() {
    let node = Node::new();
    let (a, b, c) = (
        node.connect(A).await,
        node.connect(B).await,
        node.connect(C).await,
    );
    node.has(B);
    node.get(A).await;
    node.get(C).await;
    assert_eq!(next(&b).await.unwrap().message_type, MessageType::Get);

    let mut not_found = 1u16.to_le_bytes().to_vec();
    not_found.push(1);
    not_found.extend_from_slice(&HASH);
    node.router
        .route(&B, MSG_NOTFOUND_CONTENT, &FORK_ID, &not_found)
        .await
        .unwrap();
    for peer in [&a, &c] {
        let m = next(peer).await.expect("an answer");
        assert_eq!(m.message_type, MessageType::NotFoundContent);
    }
    // B is no longer thought to have it, so the next GET is answered at once.
    assert_eq!(node.get(A).await.unwrap().0, MSG_NOTFOUND_CONTENT);
}

#[tokio::test]
async fn content_from_a_relayed_get_reaches_all_who_asked() {
    let node = Node::new();
    let (a, _b, c) = (
        node.connect(A).await,
        node.connect(B).await,
        node.connect(C).await,
    );
    let body = b"hello from B";
    let hash = *swimchain::storage::blob::ContentBlobHash::compute(body).as_bytes();
    node.content
        .on_i_have(&IHavePayload::with_provider(hash, B), B);
    for asker in [A, C] {
        let relayed = node.router.route(&asker, MSG_GET, &FORK_ID, &hash).await;
        assert!(relayed.unwrap().is_none());
    }
    let mut data = hash.to_vec();
    data.extend_from_slice(&(body.len() as u32).to_le_bytes());
    data.extend_from_slice(body);
    node.router
        .route(
            &B,
            swimchain::types::constants::MSG_DATA_CONTENT,
            &FORK_ID,
            &data,
        )
        .await
        .unwrap();
    for peer in [&a, &c] {
        let m = next(peer).await.expect("the content");
        assert_eq!(m.message_type, MessageType::DataContent);
        assert_eq!(m.payload, data);
    }
}
