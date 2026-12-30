//! Ponzinomics (PONZI): the staking program, frozen on Solana. Not audited by a human.
//! Lean's Fair Launch sells the coin, opens the Meteora pool, and hands this program two things for good:
//! the right to print the coin, and the pool's locked liquidity with its trade fees.
//!
//! 1. Stake coins. A staked balance grows by a fixed timetable: START_BPS a day, halving every HALVE_DAYS.
//! 2. Trade fees arrive in SOL and are shared between stakers by size. The team gets TEAM_BPS of them,
//!    and nothing until the falling opening fee has ended. The opening hour's fees are let out evenly
//!    until a day after that hour, so they pay people who stay, not whoever is quickest.
//! 3. Unstaking burns BURN_BPS of what is taken out.
//! There is no owner, no settings and no pause. Unstaking and collecting work even if Meteora does not.
//!
//! A stake is held as shares. One share is worth `growth(now)` coins, which depends on the clock and nothing else,
//! so growth can never change how a fee is split, whatever order things happen in.
use solana_program::{
    account_info::AccountInfo, clock::Clock, entrypoint, entrypoint::ProgramResult,
    instruction::{AccountMeta, Instruction}, program::{invoke, invoke_signed}, program_error::ProgramError, pubkey,
    pubkey::Pubkey, rent::Rent, sysvar::Sysvar,
};
//
//

// ---- The rules. Change them here, before the program is frozen. ----
const START_BPS: u64 = 2_000; // growth a day at the start: 20%
const HALVE_DAYS: i64 = 10; // the daily rate halves this often
const TEAM_BPS: u64 = 3_000; // the team's part of the fees that reach us: 30%
const BURN_BPS: u64 = 7_500; // burned when unstaking: 75%
// --------------------------------------------------------------------

//
const LEAN: Pubkey = pubkey!("5QF8ShqABQuYEyA1WESXtKYKVmvAVTD1cBgQtJAUbyDq"); // Fair Launch into Meteora DAMM v2, frozen
//
//
const TOKEN: Pubkey = pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
const T22: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
const ATA: Pubkey = pubkey!("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL");
const WSOL: Pubkey = pubkey!("So11111111111111111111111111111111111111112");
const METEORA: Pubkey = pubkey!("cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG");
const SYSTEM_ID: Pubkey = pubkey!("11111111111111111111111111111111");
const BPS: u64 = 10_000;

// ---- Growth. Fixed point: ONE is 1.0. All tables are worked out by the compiler from the rules above. ----
const Q: u32 = 56;
const ONE: u128 = 1 << Q;
const PERIODS: usize = 24; // after this many halvings growth is under two millionths of a percent a day, and stops
const BITS: usize = 16; // a day is split into 65,536 steps
const fn isqrt(n: u128) -> u128 {
    let mut x = 1u128 << ((128 - n.leading_zeros() + 1) / 2);
    loop { let y = (x + n / x) / 2; if y >= x { return x; } x = y; }
}
const fn mul(a: u128, b: u128) -> u128 { a * b >> Q }
/// One day's growth in each period.
const DAILY: [u128; PERIODS] = {
    let (mut t, mut i) = ([0; PERIODS], 0);
    while i < PERIODS { t[i] = ONE + (ONE * START_BPS as u128 / BPS as u128 >> i); i += 1; }
    t
};
/// Growth from the opening to the start of each period.
const REACHED: [u128; PERIODS + 1] = {
    let (mut t, mut i) = ([ONE; PERIODS + 1], 0);
    while i < PERIODS {
        let (mut g, mut d) = (t[i], 0);
        while d < HALVE_DAYS { g = mul(g, DAILY[i]); d += 1; }
        t[i + 1] = g;
        i += 1;
    }
    t
};
/// Growth over a half, a quarter, an eighth ... of a day in each period.
static ROOTS: [[u64; BITS]; PERIODS] = {
    let (mut t, mut i) = ([[0; BITS]; PERIODS], 0);
    while i < PERIODS {
        let (mut g, mut b) = (DAILY[i], 0);
        while b < BITS { g = isqrt(g << Q); t[i][b] = g as u64; b += 1; }
        i += 1;
    }
    t
};
const _: () = assert!(REACHED[PERIODS] < ONE << 13 && START_BPS <= 10_000 && TEAM_BPS <= BPS && BURN_BPS <= BPS, "a rule is out of range");
/// What one share is worth, `t` seconds after the opening, when a day has `day` seconds.
fn growth(t: i64, day: i64) -> u128 {
    let t = t.max(0);
    let (days, part) = (t / day, ((t % day) as u64) << BITS);
    let period = days / HALVE_DAYS;
    if period >= PERIODS as i64 { return REACHED[PERIODS]; }
    let p = period as usize;
    let mut g = REACHED[p];
    for _ in 0..days % HALVE_DAYS { g = mul(g, DAILY[p]); }
    let part = part / day as u64;
    for (b, r) in ROOTS[p].iter().enumerate() { if part >> (BITS - 1 - b) & 1 == 1 { g = mul(g, *r as u128); } }
    g
}

entrypoint!(process);
#[cfg(target_os = "solana")]
#[no_mangle]
fn custom_panic(_: &core::panic::PanicInfo<'_>) {} // no message, so the program is smaller

/// An account's fields, stored one after the other, numbers little-endian.
trait Raw: Sized { const N: usize; fn get(d: &[u8]) -> Self; fn put(&self, d: &mut [u8]); }
macro_rules! number { ($($t:ty)*) => { $(impl Raw for $t { const N: usize = core::mem::size_of::<$t>();
    fn get(d: &[u8]) -> Self { let mut b = [0; Self::N]; b.copy_from_slice(d); <$t>::from_le_bytes(b) }
    fn put(&self, d: &mut [u8]) { d.copy_from_slice(&self.to_le_bytes()) } })* } }
number!(u8 u64 i64 u128);
impl Raw for Pubkey { const N: usize = 32;
    fn get(d: &[u8]) -> Self { let mut b = [0; 32]; b.copy_from_slice(d); Pubkey::new_from_array(b) }
    fn put(&self, d: &mut [u8]) { d.copy_from_slice(self.as_ref()) } }
macro_rules! account { ($(#[$m:meta])* $name:ident { $($(#[$f:meta])* $k:ident: $t:ty,)* }) => {
    $(#[$m])* pub struct $name { $($(#[$f])* pub $k: $t),* }
    impl Raw for $name { const N: usize = 0 $(+ <$t as Raw>::N)*;
        fn get(d: &[u8]) -> Self { let mut i = 0; $(let $k = <$t as Raw>::get(&d[i..i + <$t as Raw>::N]); i += <$t as Raw>::N;)* let _ = i; Self { $($k),* } }
        fn put(&self, d: &mut [u8]) { let mut i = 0; $(self.$k.put(&mut d[i..i + <$t as Raw>::N]); i += <$t as Raw>::N;)* let _ = i; } }
} }

account! {
/// One per coin. Its address is where Lean sends the printing right: seeds are the coin's address alone.
Coin {
    init: u8,
    bump: u8,
    mint: Pubkey,
    team: Pubkey,
    /// 86,400 except on test networks
    day: i64,
    /// when the pool opened. 0 until then
    open_at: i64,
    /// when the opening fee has come down to normal
    fee_ends: i64,
    pool: Pubkey,
    position: Pubkey,
    /// our token account holding the position's NFT
    nft: Pubkey,
    /// growth can never pass this, so the supply always fits in a Solana coin and nobody can be trapped by it
    top: u128,
    shares: u64,
    /// coins in the vault that belong to stakers
    held: u64,
    printed: u64,
    burned: u64,
    /// SOL per share so far, times 2^64
    acc: u128,
    /// owed to stakers and not collected
    staker_pot: u64,
    team_pot: u64,
    /// fees from the opening hour, and any that came in while nobody was staked. Let out evenly until wait_end
    wait: u64,
    wait_last: i64,
    wait_end: i64,
    harvested: i64,
    fees: u64,
    paid: u64,
} }
const COIN_LEN: usize = <Coin as Raw>::N;

account! {
Stake { init: u8, owner: Pubkey, shares: u64, acc: u128, owed: u64, } }
const STAKE_LEN: usize = <Stake as Raw>::N;

fn need(ok: bool, c: u32) -> ProgramResult { if ok { Ok(()) } else { Err(ProgramError::Custom(c)) } }
fn add(a: u64, b: u64) -> Result<u64, ProgramError> { a.checked_add(b).ok_or(ProgramError::ArithmeticOverflow) }
fn sub(a: u64, b: u64) -> Result<u64, ProgramError> { a.checked_sub(b).ok_or(ProgramError::ArithmeticOverflow) }
fn narrow(a: u128) -> Result<u64, ProgramError> { a.try_into().map_err(|_| ProgramError::ArithmeticOverflow) }
fn part(a: u64, bps: u64) -> u64 { (a as u128 * bps as u128 / BPS as u128) as u64 }

impl Coin {
    fn growth(&self, now: i64) -> u128 { growth(now - self.open_at, self.day).min(self.top) }
    /// Print what staked balances have grown by. Returns how many coins to mint into the vault.
    fn grow(&mut self, now: i64) -> Result<u64, ProgramError> {
        let due = narrow(self.shares as u128 * self.growth(now) >> Q)?.saturating_sub(self.held);
        self.held = add(self.held, due)?;
        self.printed = self.printed.saturating_add(due); // running totals are only for show, so they must never stop anyone
        Ok(due)
    }
    fn share(&mut self, n: u64) -> ProgramResult {
        self.acc += ((n as u128) << 64) / self.shares as u128;
        self.staker_pot = add(self.staker_pot, n)?;
        Ok(())
    }
    /// Pay stakers the part of the waiting fees that is due by now.
    fn let_out(&mut self, now: i64) -> ProgramResult {
        let t = now - self.wait_last;
        if self.wait == 0 || t <= 0 { return Ok(()); }
        if self.shares == 0 { self.wait_end += t; } // the clock stops while there is nobody to pay
        else {
            let n = if now >= self.wait_end { self.wait } else { (self.wait as u128 * t as u128 / (self.wait_end - self.wait_last) as u128) as u64 };
            if n == 0 { return Ok(()); }
            self.wait -= n;
            self.share(n)?;
        }
        self.wait_last = now;
        Ok(())
    }
    fn take_fees(&mut self, n: u64, now: i64) -> ProgramResult {
        // We only see a total. If any of it could be from the opening hour, all of it goes to stakers, over the next day.
        let opening = self.harvested < self.fee_ends;
        let team = if opening { 0 } else { part(n, TEAM_BPS) };
        self.harvested = self.harvested.max(now);
        self.fees = self.fees.saturating_add(n);
        self.team_pot = add(self.team_pot, team)?;
        let n = n - team;
        if n == 0 { return Ok(()); }
        if self.shares > 0 && !opening { return self.share(n); }
        self.wait = add(self.wait, n)?;
        self.wait_last = now;
        // The end is the same however often fees are brought in during the hour. If nobody brings them in just after it, the first
        // collection that follows moves the end once, to a day later, for everything still waiting.
        self.wait_end = self.wait_end.max(if opening { now.max(self.fee_ends) } else { now } + self.day);
        Ok(())
    }
}
impl Stake {
    fn settle(&mut self, c: &Coin) -> ProgramResult {
        self.owed = add(self.owed, narrow(self.shares as u128 * (c.acc - self.acc) >> 64)?)?;
        self.acc = c.acc;
        Ok(())
    }
}

fn u64_at(d: &[u8], i: usize) -> u64 { u64::get(&d[i..i + 8]) }
fn key_at(d: &[u8], i: usize) -> Pubkey { Pubkey::get(&d[i..i + 32]) }
fn ata(owner: &Pubkey, mint: &Pubkey, program: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[owner.as_ref(), program.as_ref(), mint.as_ref()], &ATA).0
}
fn amount_of(a: &AccountInfo) -> Result<u64, ProgramError> {
    let d = a.try_borrow_data()?;
    need(d.len() >= 72, 13)?;
    Ok(u64_at(&d, 64))
}
/// A token account that belongs to this wallet now. An address alone isn't enough: the token program lets a wallet sign an account away for good,
/// and then a stake could be sold without the burn. The token program itself refuses the wrong coin.
fn own(a: &AccountInfo, user: &Pubkey) -> ProgramResult {
    let d = a.try_borrow_data()?;
    need(*a.owner == TOKEN && d.len() == 165 && key_at(&d, 32) == *user, 7)
}
fn create<'b>(payer: &AccountInfo<'b>, acc: &AccountInfo<'b>, system: &AccountInfo<'b>, owner: &Pubkey, len: usize, seeds: &[&[u8]]) -> ProgramResult {
    // Works even if someone sent lamports here first to block it.
    let infos = [payer.clone(), acc.clone(), system.clone()];
    let to_system = |tag: u32, body: &[u8], accounts| Instruction { program_id: SYSTEM_ID, data: [&tag.to_le_bytes(), body].concat(), accounts };
    let own = || AccountMeta::new(*acc.key, true);
    let miss = Rent::get()?.minimum_balance(len).saturating_sub(acc.lamports());
    if miss > 0 { invoke(&to_system(2, &miss.to_le_bytes(), vec![AccountMeta::new(*payer.key, true), w(acc)]), &infos)?; }
    invoke_signed(&to_system(8, &(len as u64).to_le_bytes(), vec![own()]), &infos, &[seeds])?; // allocate
    invoke_signed(&to_system(1, owner.as_ref(), vec![own()]), &infos, &[seeds]) // assign
}
fn read_coin(id: &Pubkey, a: &AccountInfo) -> Result<Coin, ProgramError> {
    need(a.owner == id && a.data_len() == COIN_LEN, 2)?;
    let c = Coin::get(&a.try_borrow_data()?);
    need(c.init == 1, 2)?;
    Ok(c)
}
fn save<T: Raw>(x: &T, a: &AccountInfo) -> ProgramResult { need(a.data_len() == T::N, 2)?; x.put(&mut a.try_borrow_mut_data()?); Ok(()) }
fn w(a: &AccountInfo) -> AccountMeta { AccountMeta::new(*a.key, false) }
fn r(a: &AccountInfo) -> AccountMeta { AccountMeta::new_readonly(*a.key, false) }
/// A call to the normal token program, signed by the coin's own account.
fn token(all: &[AccountInfo], c: &Coin, tag: u8, n: u64, accounts: Vec<AccountMeta>) -> ProgramResult {
    if n == 0 { return Ok(()); }
    let mut data = vec![tag];
    data.extend_from_slice(&n.to_le_bytes());
    invoke_signed(&Instruction { program_id: TOKEN, data, accounts }, all, &[&[c.mint.as_ref(), &[c.bump]]])
}
const TRANSFER: u8 = 3; const MINT_TO: u8 = 7; const BURN: u8 = 8;

const USER: usize = 0; const COIN: usize = 1; const STAKE: usize = 2; const MINT: usize = 3; const VAULT: usize = 4; const UCOINS: usize = 5;
const CASH: usize = 6; const USOL: usize = 7; const TOKENP: usize = 8; const SYSTEM: usize = 9; const POOL: usize = 10; const POSITION: usize = 11;
const NFT: usize = 12; const AUTH: usize = 13; const PVA: usize = 14; const PVB: usize = 15; const WSOLM: usize = 16; const EVENT: usize = 17; const METP: usize = 18;

/// Collect the trade fees our locked liquidity has earned. Returns how much SOL arrived.
fn harvest(a: &[AccountInfo], c: &Coin) -> Result<u64, ProgramError> {
    if a.len() < 19 { return Err(ProgramError::NotEnoughAccountKeys); }
    need(*a[METP].key == METEORA && *a[POOL].key == c.pool && *a[POSITION].key == c.position && *a[NFT].key == c.nft, 10)?;
    let before = amount_of(&a[CASH])?;
    // Meteora can be upgraded, and this call lends it our signature. Whatever it does, all it may change here is to add to the two balances.
    let look = || -> Result<[Vec<u8>; 4], ProgramError> { Ok([a[VAULT].try_borrow_data()?.to_vec(), a[CASH].try_borrow_data()?.to_vec(), a[MINT].try_borrow_data()?.to_vec(), a[NFT].try_borrow_data()?.to_vec()]) };
    let mut old = look()?;
    need(old[0].len() >= 72, 13)?;
    let accounts = vec![r(&a[AUTH]), r(&a[POOL]), w(&a[POSITION]), w(&a[VAULT]), w(&a[CASH]), w(&a[PVA]), w(&a[PVB]), r(&a[MINT]), r(&a[WSOLM]), r(&a[NFT]),
        AccountMeta::new_readonly(*a[COIN].key, true), r(&a[TOKENP]), r(&a[TOKENP]), r(&a[EVENT]), r(&a[METP])];
    let ix = Instruction { program_id: METEORA, data: vec![180, 38, 154, 17, 133, 33, 162, 211], accounts };
    invoke_signed(&ix, a, &[&[c.mint.as_ref(), &[c.bump]]])?;
    let new = look()?;
    for i in 0..2 {
        need(new[i].len() == old[i].len() && u64_at(&new[i], 64) >= u64_at(&old[i], 64), 28)?;
        old[i][64..72].copy_from_slice(&new[i][64..72]);
    }
    need(new == old, 28)?;
    sub(amount_of(&a[CASH])?, before)
}

pub fn process(id: &Pubkey, a: &[AccountInfo], data: &[u8]) -> ProgramResult {
//
//
    let (&tag, rest) = data.split_first().ok_or(ProgramError::InvalidInstructionData)?;
    match tag {
        0 => return create_coin(id, a, rest),
        1 => return open(id, a),
        6 => return pay_team(id, a),
        2..=5 | 7 => {}
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    // Stake, unstake, collect, update and close take the same accounts. Those from POOL on are only needed to bring fees in.
    need(rest.len() == 9 && rest[8] < 2, 11)?;
    let (n, fetch) = (u64_at(rest, 0), rest[8] == 1);
    if a.len() < 10 { return Err(ProgramError::NotEnoughAccountKeys); }
    let (user, coin, stake) = (&a[USER], &a[COIN], &a[STAKE]);
    need(user.is_signer, 1)?;
    let mut c = read_coin(id, coin)?;
    need(c.open_at > 0, 19)?;
    need(*a[MINT].key == c.mint && *a[VAULT].key == ata(coin.key, &c.mint, &TOKEN) && *a[CASH].key == ata(coin.key, &WSOL, &TOKEN), 4)?;
    need(*a[TOKENP].key == TOKEN && *a[SYSTEM].key == SYSTEM_ID, 5)?;
    let seeds: [&[u8]; 3] = [b"stake", coin.key.as_ref(), user.key.as_ref()];
    let (pda, bump) = Pubkey::find_program_address(&seeds, id);
    need(pda == *stake.key, 8)?;
    let mut s = if stake.owner == id {
        need(stake.data_len() == STAKE_LEN, 8)?;
        let x = Stake::get(&stake.try_borrow_data()?);
        need(x.init == 1 && x.owner == *user.key, 8)?;
        Some(x)
    } else { None };
    let now = Clock::get()?.unix_timestamp;

    // Everything is brought up to date before anything changes hands.
    c.let_out(now)?;
    // A new stake must bring the fees in first, or it would share in trades made before it. Every way out may skip that.
    need(fetch || tag != 2, 20)?;
    if fetch { let got = harvest(a, &c)?; c.take_fees(got, now)?; }
    if let Some(s) = s.as_mut() { s.settle(&c)?; }
    let due = c.grow(now)?;
    token(a, &c, MINT_TO, due, vec![w(&a[MINT]), w(&a[VAULT]), AccountMeta::new_readonly(*coin.key, true)])?;

    match tag {
        2 => { // stake
            own(&a[UCOINS], user.key)?;
            if s.is_none() {
                // a program could sell receipts for its stake, and so let people leave without the burn. Two people who trust
                // each other can still make a private deal; no program can see that
                need(solana_curve25519::edwards::validate_edwards(&solana_curve25519::edwards::PodEdwardsPoint(user.key.to_bytes())), 9)?;
                create(user, stake, &a[SYSTEM], id, STAKE_LEN, &[seeds[0], seeds[1], seeds[2], &[bump]])?;
                s = Some(Stake { init: 1, owner: *user.key, shares: 0, acc: c.acc, owed: 0 });
            }
            let s = s.as_mut().unwrap();
            let sh = narrow(((n as u128) << Q) / c.growth(now))?;
            need(sh > 0, 12)?;
            s.shares = add(s.shares, sh)?;
            c.shares = add(c.shares, sh)?;
            c.held = add(c.held, n)?;
            token(a, &c, TRANSFER, n, vec![w(&a[UCOINS]), w(&a[VAULT]), AccountMeta::new_readonly(*user.key, true)])?;
        }
        3 => { // unstake n coins, or all of them when n is u64::MAX
            own(&a[UCOINS], user.key)?;
            let s = s.as_mut().ok_or(ProgramError::Custom(8))?;
            let g = c.growth(now);
            let sh = if n == u64::MAX { s.shares } else { narrow(((n as u128) << Q).div_ceil(g))? };
            need(sh > 0 && sh <= s.shares, 14)?;
            let out = narrow(sh as u128 * g >> Q)?;
            s.shares -= sh;
            c.shares = sub(c.shares, sh)?;
            c.held = sub(c.held, out)?;
            let keep = part(out, BPS - BURN_BPS); // rounded down, so taking out crumbs burns more, not less
            c.burned = c.burned.saturating_add(out - keep);
            token(a, &c, BURN, out - keep, vec![w(&a[VAULT]), w(&a[MINT]), AccountMeta::new_readonly(*coin.key, true)])?;
            token(a, &c, TRANSFER, keep, vec![w(&a[VAULT]), w(&a[UCOINS]), AccountMeta::new_readonly(*coin.key, true)])?;
        }
        4 => { // collect SOL, as wrapped SOL that the wallet's owner can unwrap in the same transaction
            own(&a[USOL], user.key)?;
            let s = s.as_mut().ok_or(ProgramError::Custom(8))?;
            let got = s.owed;
            need(got > 0, 15)?;
            s.owed = 0;
            c.staker_pot = sub(c.staker_pot, got)?;
            c.paid = c.paid.saturating_add(got);
            token(a, &c, TRANSFER, got, vec![w(&a[CASH]), w(&a[USOL]), AccountMeta::new_readonly(*coin.key, true)])?;
        }
        5 => {} // only bring everything up to date. Anyone may, with or without a stake
        _ => { // close an empty stake and get its rent back
            let x = s.take().ok_or(ProgramError::Custom(8))?;
            need(x.shares == 0 && x.owed == 0, 14)?;
            save(&c, coin)?;
            let all = stake.lamports();
            **stake.try_borrow_mut_lamports()? = 0;
            let t = add(user.lamports(), all)?;
            **user.try_borrow_mut_lamports()? = t;
            stake.resize(0)?;
            stake.assign(&SYSTEM_ID);
            return Ok(());
        }
    }
    if let Some(s) = s { save(&s, stake)?; }
    save(&c, coin)
}

/// payer, coin's own key, coin account, system. Data: team, seconds in a day.
/// The coin's key must sign, so nobody else can choose the team. Done before the sale is announced, so buyers can read it.
fn create_coin(id: &Pubkey, a: &[AccountInfo], d: &[u8]) -> ProgramResult {
    let [payer, mint, coin, system] = a else { return Err(ProgramError::NotEnoughAccountKeys) };
    need(payer.is_signer && mint.is_signer && *system.key == SYSTEM_ID && d.len() == 40, 1)?;
    let (team, day) = (key_at(d, 0), u64_at(d, 32) as i64);
//
    need(day == 86_400, 24)?;
//
//
    let (pda, bump) = Pubkey::find_program_address(&[mint.key.as_ref()], id);
    need(pda == *coin.key && coin.data_is_empty() && coin.owner != id, 2)?;
    create(payer, coin, system, id, COIN_LEN, &[mint.key.as_ref(), &[bump]])?;
    let zero = Pubkey::default();
    save(&Coin { init: 1, bump, mint: *mint.key, team, day, open_at: 0, fee_ends: 0, pool: zero, position: zero, nft: zero, top: 0, shares: 0, held: 0, printed: 0, burned: 0,
        acc: 0, staker_pot: 0, team_pot: 0, wait: 0, wait_last: 0, wait_end: 0, harvested: 0, fees: 0, paid: 0 }, coin)
}

/// coin account, mint, Lean's record of the launch, our NFT account. Anyone may call it once Lean has opened the pool.
/// Everything is read from Lean's own record, so a stranger's pool or position can't be put in its place.
fn open(id: &Pubkey, a: &[AccountInfo]) -> ProgramResult {
    let [coin, mint, launch, nft] = a else { return Err(ProgramError::NotEnoughAccountKeys) };
    let mut c = read_coin(id, coin)?;
    need(c.open_at == 0, 33)?;
    need(*mint.key == c.mint && *mint.owner == TOKEN, 4)?;
    {   // the printing right is ours
        let m = mint.try_borrow_data()?;
        need(m.len() == 82 && m[0..4] == [1, 0, 0, 0] && key_at(&m, 4) == *coin.key, 21)?;
        need(m[46..50] == [0, 0, 0, 0], 26)?; // and nobody can freeze the vault. Once empty, this can never be filled again
        c.top = ((u64::MAX as u128) << Q) / u64_at(&m, 36).max(1) as u128;
    }
    need(*launch.owner == LEAN, 22)?;
    let l = launch.try_borrow_data()?;
    // a finished Meteora launch of this coin, handed to this account
    need(l.len() == 744 && l[..8] == *b"LLAUNCH1" && l[10] == 3 && l[11] == 2, 22)?;
    need(key_at(&l, 16) == c.mint && key_at(&l, 472) == *id && key_at(&l, 536) == *coin.key, 22)?;
    // Trade fees come in SOL only. With this setting Lean refuses a pool with SOL first, which `harvest` relies on.
    need(l[9] == 0 && l[601] == 0 && l[602] == 1, 27)?; // sold for SOL, liquidity locked for good, fees in SOL only
    let position_nft = key_at(&l, 712);
    need(*nft.key == ata(coin.key, &position_nft, &T22) && *nft.owner == T22, 23)?;
    {   let n = nft.try_borrow_data()?;
        need(n.len() >= 165 && key_at(&n, 0) == position_nft && key_at(&n, 32) == *coin.key && u64_at(&n, 64) == 1, 23)?; }
    c.pool = key_at(&l, 320);
    c.position = Pubkey::find_program_address(&[b"position", position_nft.as_ref()], &METEORA).0;
    c.nft = *nft.key;
    c.open_at = u64_at(&l, 280) as i64;
    let periods = u16::from_le_bytes([l[604], l[605]]) as i64;
    c.fee_ends = c.open_at + periods * u64_at(&l, 614) as i64;
    c.harvested = c.open_at;
    need(c.open_at > 0, 22)?;
    save(&c, coin)
}

/// coin account, our SOL, a wrapped SOL account the team's wallet owns, token program. Anyone may call it; the SOL can only go to the team.
fn pay_team(id: &Pubkey, a: &[AccountInfo]) -> ProgramResult {
    let [coin, cash, to, tokenp] = a else { return Err(ProgramError::NotEnoughAccountKeys) };
    let mut c = read_coin(id, coin)?;
    need(*cash.key == ata(coin.key, &WSOL, &TOKEN) && *tokenp.key == TOKEN, 16)?;
    own(to, &c.team).map_err(|_| ProgramError::Custom(16))?;
    let n = c.team_pot;
    c.team_pot = 0;
    token(a, &c, TRANSFER, n, vec![w(cash), w(to), AccountMeta::new_readonly(*coin.key, true)])?;
    save(&c, coin)
}
