//! A peer must not be able to replace our history with one it made up.
//!
//! On 2026-12-21 a mainnet node dropped 5,281 canonical blocks for a 40-block
//! chain that started from a DIFFERENT first block. The deep-fork guard refused
//! that chain when it arrived, but still stored its headers; two seconds later
//! the sync timer called `adopt_heaviest_fork_if_any`, which looks only at
//! weight, and adopted it.
//!
//! These tests drive the real router and store. They open no sockets.

use std::sync::{Arc, RwLock};

use swimchain::blocks::{
    Action, ActionType, BlockBuilder, BranchPath, ContentBlock, RootBlock, SpaceBlock,
};
use swimchain::crypto::signature::{generate_keypair, sign};
use swimchain::network::messages::{BlockDataPayload, BlocksPayload, SerializedBlock};
use swimchain::network::{NetworkContext, NetworkMode};
use swimchain::node::metrics::NodeMetrics;
use swimchain::node::MessageRouter;
use swimchain::storage::chain::ChainStore;
use swimchain::types::constants::{MSG_BLOCKS, MSG_BLOCK_DATA};
use swimchain::types::serialize::Serialize;
use tempfile::TempDir;

const PEER: [u8; 32] = [7u8; 32];
const FORK_ID: [u8; 32] = [0u8; 32];
const TIP: u64 = 20;
/// Work of one honest block here: one post.
const HONEST: u64 = 10;

/// One block with its bodies, as a peer would hold it.
struct Block {
    root: RootBlock,
    space: Option<SpaceBlock>,
    content: Option<ContentBlock>,
}

impl Block {
    /// The BLOCKS wire format: root, then each space with its content blocks.
    fn batch_entry(&self) -> SerializedBlock {
        fn put(data: &mut Vec<u8>, bytes: &[u8]) {
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        let mut data = Vec::new();
        put(&mut data, &bincode::serialize(&self.root).unwrap());
        match (&self.space, &self.content) {
            (Some(space), Some(content)) => {
                data.extend_from_slice(&1u32.to_le_bytes());
                put(&mut data, &bincode::serialize(space).unwrap());
                data.extend_from_slice(&1u32.to_le_bytes());
                put(&mut data, &bincode::serialize(content).unwrap());
            }
            _ => data.extend_from_slice(&0u32.to_le_bytes()),
        }
        SerializedBlock { data }
    }

    fn gossip(&self) -> Vec<u8> {
        let mut p = BlockDataPayload::new(self.root.hash());
        p.root_block = bincode::serialize(&self.root).unwrap();
        if let (Some(space), Some(content)) = (&self.space, &self.content) {
            p.space_blocks.push(bincode::serialize(space).unwrap());
            p.content_blocks.push(bincode::serialize(content).unwrap());
        }
        p.to_bytes()
    }
}

/// A header with nothing behind it, claiming `work`.
fn bare(height: u64, prev: [u8; 32], work: u64) -> Block {
    let root = RootBlock::from_hashes(
        vec![],
        work,
        prev,
        0,
        1_700_000_000 + height,
        30,
        height,
        [0u8; 32],
    );
    Block {
        root,
        space: None,
        content: None,
    }
}

/// An honest block: one signed post worth `work`, with every sum correct.
fn honest(height: u64, prev: [u8; 32], work: u64) -> Block {
    let ts = 1_700_000_000 + height;
    let keypair = generate_keypair();
    let content_hash =
        *blake3::hash(&[&prev[..], &height.to_le_bytes(), &work.to_le_bytes()].concat()).as_bytes();
    let mut msg = content_hash.to_vec();
    msg.extend_from_slice(&ts.to_le_bytes());
    msg.push(0);
    let action = Action {
        action_type: ActionType::Post,
        actor: keypair.public_key.0,
        timestamp: ts,
        content_hash: Some(content_hash),
        parent_id: None,
        pow_nonce: height,
        pow_work: work,
        pow_target: [0u8; 32],
        signature: sign(&keypair.private_key, &msg).0,
        emoji: None,
        media_refs: vec![],
        display_name: None,
        replaces_pending: None,
        private: false,
    };
    let content = ContentBlock::new(
        content_hash,
        [0x55; 32],
        vec![action],
        None,
        ts,
        BranchPath::root(),
    )
    .unwrap();
    let space = SpaceBlock::from_content_blocks([0x55; 32], &[content.clone()], None, ts);
    let root = RootBlock::from_space_blocks(&[space.clone()], prev, 0, ts, 30, height, [0u8; 32]);
    Block {
        root,
        space: Some(space),
        content: Some(content),
    }
}

struct Node {
    _dir: TempDir,
    store: Arc<ChainStore>,
    router: MessageRouter,
    genesis: [u8; 32],
    chain: Vec<[u8; 32]>,
}

impl Node {
    /// A node on the real first block with `TIP` honest blocks, all of them
    /// received from a peer.
    async fn synced() -> Self {
        let node = Self::fresh().await;
        let mut prev = node.genesis;
        let mut chain = vec![prev];
        for h in 1..=TIP {
            let b = honest(h, prev, HONEST);
            node.batch(&[b.batch_entry()]).await;
            prev = b.root.hash();
            chain.push(prev);
        }
        let node = Self { chain, ..node };
        node.assert_intact("before the attack");
        node
    }

    /// A brand-new node: only the first block, as `NodeManager` seeds it.
    async fn fresh() -> Self {
        NetworkContext::set_mode(NetworkMode::Regtest);
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ChainStore::open(dir.path()).unwrap());
        let first = RootBlock::canonical_genesis();
        store.put_root_block_with_fork_resolution(&first).unwrap();
        let router = MessageRouter::builder()
            .metrics(Arc::new(NodeMetrics::new()))
            .chain_store(store.clone())
            .block_builder(Arc::new(RwLock::new(BlockBuilder::new(30))))
            .build();
        Self {
            _dir: dir,
            store,
            router,
            genesis: first.hash(),
            chain: vec![first.hash()],
        }
    }

    async fn batch(&self, blocks: &[SerializedBlock]) {
        let payload = BlocksPayload {
            blocks: blocks.to_vec(),
        }
        .to_bytes();
        // A refusal may be an error; what matters is the state afterwards.
        let _ = self
            .router
            .route(&PEER, MSG_BLOCKS, &FORK_ID, &payload)
            .await;
    }

    async fn gossip(&self, block: &Block) {
        let _ = self
            .router
            .route(&PEER, MSG_BLOCK_DATA, &FORK_ID, &block.gossip())
            .await;
    }

    /// What the sync loop does on every pass.
    async fn timer(&self) -> bool {
        self.router.adopt_heaviest_fork_if_any().await
    }

    fn assert_intact(&self, when: &str) {
        let last = self.chain.len() as u64 - 1;
        assert_eq!(
            self.store.get_latest_height().unwrap(),
            Some(last),
            "height {when}"
        );
        assert_eq!(
            self.store.get_best_tip().unwrap(),
            self.chain.last().copied(),
            "tip {when}"
        );
        for (h, hash) in self.chain.iter().enumerate() {
            assert_eq!(
                self.store.get_root_hash_at_height(h as u64).unwrap(),
                Some(*hash),
                "block {h} {when}"
            );
        }
    }
}

/// What happened on 2026-12-21: a short, "heavier" chain from another first
/// block. The blocks themselves are well formed and carry real bodies.
#[tokio::test]
async fn a_chain_from_another_first_block_is_never_adopted() {
    let node = Node::synced().await;
    let first = RootBlock::genesis(1_234_567);
    let mut blocks = vec![Block {
        root: first.clone(),
        space: None,
        content: None,
    }];
    for h in 1..=5 {
        let prev = blocks.last().unwrap().root.hash();
        blocks.push(honest(h, prev, HONEST * 100));
    }
    for b in &blocks {
        node.batch(&[b.batch_entry()]).await;
    }
    node.assert_intact("when the chain arrives");
    assert!(!node.timer().await, "the timer adopted a foreign chain");
    node.assert_intact("after the timer");
}

/// The same, but LONGER than ours: it does not wait for the timer.
#[tokio::test]
async fn a_longer_chain_from_another_first_block_is_never_adopted() {
    let node = Node::synced().await;
    let mut prev = RootBlock::genesis(1_234_567);
    node.batch(&[Block {
        root: prev.clone(),
        space: None,
        content: None,
    }
    .batch_entry()])
        .await;
    for h in 1..=TIP + 3 {
        let b = honest(h, prev.hash(), HONEST * 100);
        node.batch(&[b.batch_entry()]).await;
        prev = b.root;
    }
    node.timer().await;
    node.assert_intact("after a longer foreign chain");
}

/// A brand-new node holds only the first block, so there is no "below the tip"
/// to protect it: a foreign first block must be refused as such.
#[tokio::test]
async fn a_new_node_keeps_its_first_block() {
    for by_gossip in [false, true] {
        let node = Node::fresh().await;
        let mut first = RootBlock::genesis(1_234_567);
        first.total_pow = 1_000;
        let b = Block {
            root: first,
            space: None,
            content: None,
        };
        if by_gossip {
            node.gossip(&b).await;
        } else {
            node.batch(&[b.batch_entry()]).await;
        }
        node.timer().await;
        node.assert_intact("after a foreign first block");
    }
}

/// One header on our OWN first block, with nothing behind it, claiming a huge
/// amount of work. No work was done and no second block is needed.
#[tokio::test]
async fn one_empty_header_claiming_huge_work_is_never_adopted() {
    for by_gossip in [false, true] {
        let node = Node::synced().await;
        let forged = bare(1, node.genesis, u64::MAX / 4);
        if by_gossip {
            node.gossip(&forged).await;
        } else {
            node.batch(&[forged.batch_entry()]).await;
        }
        assert!(!node.timer().await, "the timer adopted one forged header");
        node.assert_intact("after one forged header");
    }
}

/// As above, but the header comes with real bodies whose work does not add up
/// to what it claims.
#[tokio::test]
async fn a_header_claiming_more_work_than_its_bodies_is_never_adopted() {
    let node = Node::synced().await;
    let mut forged = honest(1, node.genesis, HONEST);
    forged.root.total_pow = u64::MAX / 4;
    node.batch(&[forged.batch_entry()]).await;
    assert!(!node.timer().await, "the timer adopted an inflated header");
    node.assert_intact("after an inflated header");

    // Directly on our tip there is no fork to resolve, only a false claim.
    let mut forged = honest(TIP + 1, *node.chain.last().unwrap(), HONEST);
    forged.root.total_pow = u64::MAX / 4;
    node.batch(&[forged.batch_entry()]).await;
    node.assert_intact("after an inflated header on our tip");
}

/// CONTROL. The 2026-08-01 recovery must keep working: an honest branch from a
/// shared ancestor, truly heavier and complete, is adopted by the timer.
#[tokio::test]
async fn an_honest_heavier_fork_is_still_adopted() {
    let node = Node::synced().await;
    let mut prev = node.chain[10];
    let mut tip = prev;
    for h in 11..=15 {
        let b = honest(h, prev, HONEST * 20);
        node.batch(&[b.batch_entry()]).await;
        prev = b.root.hash();
        tip = prev;
    }
    node.assert_intact("before the timer looks at the honest fork");
    assert!(node.timer().await, "an honest heavier fork was not adopted");
    assert_eq!(node.store.get_best_tip().unwrap(), Some(tip));
    assert_eq!(
        node.store.get_root_hash_at_height(10).unwrap(),
        Some(node.chain[10]),
        "the shared part stays"
    );
}

/// CONTROL. Headers whose bodies never arrived count as unknown, not as light:
/// once the bodies come, the branch is adopted.
#[tokio::test]
async fn a_fork_waits_for_its_bodies_and_is_adopted_when_they_come() {
    let node = Node::synced().await;
    let full = honest(11, node.chain[10], HONEST * 100);
    let header_only = Block {
        root: full.root.clone(),
        space: None,
        content: None,
    };
    node.batch(&[header_only.batch_entry()]).await;
    assert!(!node.timer().await, "adopted on a header alone");
    node.assert_intact("while the bodies are missing");
    node.batch(&[full.batch_entry()]).await;
    assert!(node.timer().await, "not adopted once complete");
    assert_eq!(node.store.get_best_tip().unwrap(), Some(full.root.hash()));
}
