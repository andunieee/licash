//! Escrowed trades, as examples: a payer locks notes for goods delivered
//! outside Licash, and someone else decides whether the payee gets them.
//!
//! - [`custodial`]: the lock pays an agent that holds the preimage. The agent
//!   can cancel at once by itself, and can also keep the payment.
//! - [`arbitrated`]: the lock pays the payee once an arbiter signs. The
//!   arbiter can never take the payment, nor refund it early by itself.
//! - [`two_of_three`]: as arbitrated, any two of the three parties signing.
//! - [`bonds`]: deposits beside the trade, each returned or forfeited alone.

#[allow(dead_code)]
mod net;

use std::sync::Arc;

use licash::{
    crypto::{schnorr_sign, x_only_pub, Signature},
    spend::{lock_hash, ChainProfile},
};
use licash_api::SpendFee;
use licash_wallet::{Error, Lock, LockState, Msat, Wallet};
use net::{Link, Net, HUB, TIMING};

const FEE: SpendFee = SpendFee {
    base: Msat::sats(2),
};
const PRICE: Msat = Msat::sats(10);
const AGREEMENT: [u8; 32] = [5; 32];

struct Party {
    _dir: tempfile::TempDir,
    wallet: Wallet<Link>,
}

impl std::ops::Deref for Party {
    type Target = Wallet<Link>;
    fn deref(&self) -> &Wallet<Link> {
        &self.wallet
    }
}

async fn party(net: &Arc<Net>, seed: u8, sats: u64) -> Party {
    let dir = tempfile::tempdir().unwrap();
    let wallet = Wallet::create(
        &dir.path().join("w.sqlite"),
        &[seed; 32],
        ChainProfile::Core30DefaultRegtest,
        Link(net.clone()),
    )
    .unwrap();
    wallet.add_hub(HUB).await.unwrap();
    if sats > 0 {
        wallet
            .receive(&net.pay(HUB, &wallet.address(), sats))
            .unwrap();
    }
    Party { _dir: dir, wallet }
}

fn market() -> Arc<Net> {
    let net = Net::new();
    net.start(HUB, FEE);
    net.open_signature_locks(HUB);
    net
}

fn available(wallet: &Wallet<Link>) -> Msat {
    let balance = wallet.balance().unwrap();
    balance.first().map_or(Msat::ZERO, |b| b.available)
}

async fn state(payer: &Party, lock: &Lock) -> LockState {
    payer.follow_lock(&lock.id).await.unwrap().state
}

fn expire(net: &Net, lock: &Lock) {
    let decided = lock.expiry + TIMING.min_depth;
    net.mine(HUB, decided - net.view(HUB).height(), None);
}

mod custodial {
    use super::*;

    const PREIMAGE: [u8; 32] = [7; 32];

    async fn escrowed(net: &Arc<Net>) -> (Party, Party, Lock) {
        let (payer, agent) = (party(net, 1, 64).await, party(net, 3, 0).await);
        let lock = payer
            .lock(HUB, &agent.address(), PRICE, lock_hash(&PREIMAGE), None)
            .await
            .unwrap();
        let incoming = agent.incoming(HUB, &lock.id).await.unwrap();
        assert_eq!(
            (incoming.amount, incoming.hash, incoming.expiry),
            (PRICE, lock_hash(&PREIMAGE), lock.expiry)
        );
        (payer, agent, lock)
    }

    #[tokio::test]
    async fn the_agent_settles_and_pays_the_payee() {
        let net = market();
        let (payer, agent, lock) = escrowed(&net).await;
        let payee = party(&net, 2, 0).await;
        assert_eq!(state(&payer, &lock).await, LockState::Locked);

        agent.claim(HUB, &lock.id, &PREIMAGE).await.unwrap();
        assert_eq!(state(&payer, &lock).await, LockState::Paid(PREIMAGE));

        let payout = Msat::sats(8);
        let sent = agent.send(HUB, &payee.address(), payout).await.unwrap();
        payee.receive(&sent.payment).unwrap();
        assert_eq!(available(&payee), payout);
    }

    #[tokio::test]
    async fn the_agent_cancels_and_the_payer_is_refunded_before_expiry() {
        let net = market();
        let (payer, agent, lock) = escrowed(&net).await;
        assert_eq!(available(&payer), Msat::sats(50));

        let release = agent.release_incoming(HUB, &lock.id).await.unwrap();
        let refunded = payer
            .refund_released(&lock.id, vec![release])
            .await
            .unwrap();
        assert_eq!(refunded.state, LockState::Refunded);
        assert!(net.view(HUB).height() < lock.expiry);
        assert_eq!(available(&payer), Msat::sats(60));
        assert!(agent.claim(HUB, &lock.id, &PREIMAGE).await.is_err());
    }

    #[tokio::test]
    async fn the_payer_is_refunded_after_expiry_if_the_agent_vanishes() {
        let net = market();
        let (payer, agent, lock) = escrowed(&net).await;
        drop(agent);
        expire(&net, &lock);
        assert_eq!(state(&payer, &lock).await, LockState::Refunded);
        assert_eq!(available(&payer), Msat::sats(60));
    }

    /// The payee draws the preimage, so the agent collects from the payer
    /// only by paying the payee. The agent's own lock expires first, which
    /// leaves it time to collect.
    #[tokio::test]
    async fn a_wrapped_payment_lets_the_agent_collect_only_by_paying_the_payee() {
        let net = market();
        let (payer, payee, agent) = (
            party(&net, 1, 64).await,
            party(&net, 2, 0).await,
            party(&net, 3, 12).await,
        );
        let hash = lock_hash(&PREIMAGE);
        let with_fee = Msat::sats(12);
        let inbound = payer
            .lock(HUB, &agent.address(), with_fee, hash, None)
            .await
            .unwrap();
        assert!(matches!(
            payee.claim(HUB, &inbound.id, &PREIMAGE).await,
            Err(Error::PaysNothing)
        ));

        let sooner = inbound.expiry - 8;
        let outbound = agent
            .lock(HUB, &payee.address(), PRICE, hash, Some(sooner))
            .await
            .unwrap();
        assert_eq!(state(&agent, &outbound).await, LockState::Locked);
        payee.claim(HUB, &outbound.id, &PREIMAGE).await.unwrap();

        let LockState::Paid(learned) = state(&agent, &outbound).await else {
            panic!("the payee claimed it");
        };
        agent.claim(HUB, &inbound.id, &learned).await.unwrap();
        assert_eq!(state(&payer, &inbound).await, LockState::Paid(PREIMAGE));
        assert_eq!(available(&payee), PRICE);
        assert_eq!(available(&agent), with_fee);
    }
}

mod arbitrated {
    use super::*;
    use k256::Scalar;

    pub fn arbiter_secret() -> Scalar {
        Scalar::from(19u64)
    }

    pub async fn escrowed(payer: &Party, payee: &Party) -> Lock {
        let key = x_only_pub(&arbiter_secret());
        let lock = payer
            .lock_signature(HUB, &payee.address(), PRICE, key, AGREEMENT, None)
            .await
            .unwrap();
        let incoming = payee.incoming(HUB, &lock.id).await.unwrap();
        assert_eq!((incoming.amount, incoming.expiry), (PRICE, lock.expiry));
        lock
    }

    pub async fn approve(arbiter: &Party, lock: &Lock) -> Signature {
        let (id, terms) = arbiter.signature_terms(HUB, &lock.id).await.unwrap();
        assert_eq!(
            (*terms.key(), *terms.commitment()),
            (x_only_pub(&arbiter_secret()), AGREEMENT)
        );
        schnorr_sign(&arbiter_secret(), &terms.digest(&id)).unwrap()
    }

    async fn trade() -> (Arc<Net>, Party, Party, Party) {
        let net = market();
        let (payer, payee, arbiter) = (
            party(&net, 1, 64).await,
            party(&net, 2, 0).await,
            party(&net, 3, 0).await,
        );
        (net, payer, payee, arbiter)
    }

    #[tokio::test]
    async fn the_arbiter_approves_the_payee_and_cannot_take_the_payment() {
        let (_net, payer, payee, arbiter) = trade().await;
        let lock = escrowed(&payer, &payee).await;
        let approval = approve(&arbiter, &lock).await;
        assert!(matches!(
            arbiter
                .claim_signature(HUB, &lock.id, PRICE, &approval)
                .await,
            Err(Error::PaysNothing)
        ));
        assert_eq!(state(&payer, &lock).await, LockState::Locked);

        payee
            .claim_signature(HUB, &lock.id, PRICE, &approval)
            .await
            .unwrap();
        assert!(matches!(state(&payer, &lock).await, LockState::Paid(_)));
        assert_eq!(available(&payee), PRICE);
        assert_eq!(available(&arbiter), Msat::ZERO);
    }

    #[tokio::test]
    async fn an_approval_of_one_trade_does_not_pay_another() {
        let (_net, payer, payee, arbiter) = trade().await;
        let approved = escrowed(&payer, &payee).await;
        let disputed = escrowed(&payer, &payee).await;
        let approval = approve(&arbiter, &approved).await;
        assert!(payee
            .claim_signature(HUB, &disputed.id, PRICE, &approval)
            .await
            .is_err());
        assert_eq!(state(&payer, &disputed).await, LockState::Locked);
        payee
            .claim_signature(HUB, &approved.id, PRICE, &approval)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn without_an_approval_the_payer_is_refunded_after_expiry() {
        let (net, payer, payee, arbiter) = trade().await;
        let lock = escrowed(&payer, &payee).await;
        assert!(matches!(
            arbiter.release_incoming(HUB, &lock.id).await,
            Err(Error::PaysNothing)
        ));
        assert!(payer.refund_released(&lock.id, vec![]).await.is_err());
        assert_eq!(state(&payer, &lock).await, LockState::Locked);

        expire(&net, &lock);
        assert_eq!(state(&payer, &lock).await, LockState::Refunded);
        assert_eq!(available(&payer), Msat::sats(60));
        let late = approve(&arbiter, &lock).await;
        assert!(payee
            .claim_signature(HUB, &lock.id, PRICE, &late)
            .await
            .is_err());
        assert_eq!(available(&payee), Msat::ZERO);
    }

    #[tokio::test]
    async fn the_payee_agrees_to_cancel_and_no_later_approval_pays_it() {
        let (net, payer, payee, arbiter) = trade().await;
        let lock = escrowed(&payer, &payee).await;
        let release = payee.release_incoming(HUB, &lock.id).await.unwrap();
        let refunded = payer
            .refund_released(&lock.id, vec![release])
            .await
            .unwrap();
        assert_eq!(refunded.state, LockState::Refunded);
        assert!(net.view(HUB).height() < lock.expiry);
        assert_eq!(available(&payer), Msat::sats(60));

        let approval = approve(&arbiter, &lock).await;
        assert!(payee
            .claim_signature(HUB, &lock.id, PRICE, &approval)
            .await
            .is_err());
    }
}

mod two_of_three {
    use super::*;
    use frost_secp256k1_tr as frost;
    use rand_core::OsRng;
    use std::collections::BTreeMap;

    const PAYER: usize = 0;
    const PAYEE: usize = 1;
    const ARBITER: usize = 2;

    struct Group {
        members: Vec<frost::keys::KeyPackage>,
        public: frost::keys::PublicKeyPackage,
    }

    impl Group {
        /// A dealer draws the shares here. Parties that trust no dealer run
        /// a distributed key generation instead.
        fn deal() -> Self {
            let ids = frost::keys::IdentifierList::Default;
            let (shares, public) = frost::keys::generate_with_dealer(3, 2, ids, OsRng).unwrap();
            let members = shares
                .into_values()
                .map(|share| share.try_into().unwrap())
                .collect();
            Self { members, public }
        }

        fn key(&self) -> [u8; 32] {
            let key = self.public.verifying_key().serialize().unwrap();
            key[1..].try_into().unwrap()
        }

        fn sign(&self, signers: &[usize], digest: &[u8; 32]) -> Result<Signature, frost::Error> {
            let mut nonces = BTreeMap::new();
            let mut commitments = BTreeMap::new();
            for &signer in signers {
                let member = &self.members[signer];
                let (nonce, commitment) = frost::round1::commit(member.signing_share(), &mut OsRng);
                nonces.insert(signer, nonce);
                commitments.insert(*member.identifier(), commitment);
            }
            let package = frost::SigningPackage::new(commitments, digest);
            let mut shares = BTreeMap::new();
            for (signer, nonce) in &nonces {
                let member = &self.members[*signer];
                let share = frost::round2::sign(&package, nonce, member)?;
                shares.insert(*member.identifier(), share);
            }
            let signature = frost::aggregate(&package, &shares, &self.public)?;
            Ok(Signature(signature.serialize()?.try_into().unwrap()))
        }
    }

    #[tokio::test]
    async fn any_two_pay_the_payee_and_no_one_does_alone() {
        for signers in [[PAYER, PAYEE], [PAYEE, ARBITER], [PAYER, ARBITER]] {
            let net = market();
            let (payer, payee) = (party(&net, 1, 64).await, party(&net, 2, 0).await);
            let group = Group::deal();
            let lock = payer
                .lock_signature(HUB, &payee.address(), PRICE, group.key(), AGREEMENT, None)
                .await
                .unwrap();
            let (id, terms) = payee.signature_terms(HUB, &lock.id).await.unwrap();
            let digest = terms.digest(&id);
            for alone in [PAYER, PAYEE, ARBITER] {
                assert!(group.sign(&[alone], &digest).is_err());
            }

            let approval = group.sign(&signers, &digest).unwrap();
            payee
                .claim_signature(HUB, &lock.id, PRICE, &approval)
                .await
                .unwrap();
            assert!(matches!(state(&payer, &lock).await, LockState::Paid(_)));
            assert_eq!(available(&payee), PRICE);
        }
    }
}

mod bonds {
    use super::*;

    const BOND: Msat = Msat::sats(3);
    const PAYER_BOND: [u8; 32] = [8; 32];
    const PAYEE_BOND: [u8; 32] = [9; 32];

    async fn post(from: &Party, arbiter: &Party, preimage: &[u8; 32]) -> Lock {
        from.lock(HUB, &arbiter.address(), BOND, lock_hash(preimage), None)
            .await
            .unwrap()
    }

    async fn give_back(arbiter: &Party, owner: &Party, bond: &Lock) {
        let release = arbiter.release_incoming(HUB, &bond.id).await.unwrap();
        let refunded = owner
            .refund_released(&bond.id, vec![release])
            .await
            .unwrap();
        assert_eq!(refunded.state, LockState::Refunded);
    }

    #[tokio::test]
    async fn a_dispute_pays_the_payee_forfeits_one_bond_and_returns_the_other() {
        let net = market();
        let (payer, payee, arbiter) = (
            party(&net, 1, 64).await,
            party(&net, 2, 64).await,
            party(&net, 3, 0).await,
        );
        let payer_bond = post(&payer, &arbiter, &PAYER_BOND).await;
        let payee_bond = post(&payee, &arbiter, &PAYEE_BOND).await;
        let trade = arbitrated::escrowed(&payer, &payee).await;

        let approval = arbitrated::approve(&arbiter, &trade).await;
        payee
            .claim_signature(HUB, &trade.id, PRICE, &approval)
            .await
            .unwrap();
        arbiter
            .claim(HUB, &payer_bond.id, &PAYER_BOND)
            .await
            .unwrap();
        give_back(&arbiter, &payee, &payee_bond).await;

        assert_eq!(
            state(&payer, &payer_bond).await,
            LockState::Paid(PAYER_BOND)
        );
        assert_eq!(available(&arbiter), BOND);
        assert_eq!(available(&payer), Msat::sats(43));
        assert_eq!(available(&payee), Msat::sats(70));
    }

    #[tokio::test]
    async fn returning_a_bond_leaves_the_trade_locked() {
        let net = market();
        let (payer, payee, arbiter) = (
            party(&net, 1, 64).await,
            party(&net, 2, 0).await,
            party(&net, 3, 0).await,
        );
        let bond = post(&payer, &arbiter, &PAYER_BOND).await;
        let trade = arbitrated::escrowed(&payer, &payee).await;
        give_back(&arbiter, &payer, &bond).await;
        assert_eq!(state(&payer, &trade).await, LockState::Locked);
        assert!(arbiter.claim(HUB, &bond.id, &PAYER_BOND).await.is_err());
    }
}
