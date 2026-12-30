# Ponzinomics (PONZI) staking program

The full source of the staking program behind PONZI. It's frozen on Solana, so nobody can change it. No human has audited it.

- Program: `CBmvuecxKJARsutroUVTKmLsJPrNzs7uvKyF7rL7eohn`
- Coin: `H5gXHgkPGwNvDUAL2s75nyzgyJexc77RyHGPFeUBLvnU`
- SHA-256 of the program on Solana: `bf1b6dc4636c63b169e7f721f50f6f0612a3d6ee491cc40709b4bca568b2c2ca`

The rules are at the top of `program/src/lib.rs`: 20% growth a day, halving every 10 days. Leaving burns 75%. The team gets 30% of the trade fees that reach the program, and none from the opening hour.

## Check it yourself

You need Rust and `cargo-build-sbf` from the Solana tools. This builds the program and prints its fingerprint:

```
cargo-build-sbf --arch v3 --tools-version v1.57 --sbf-out-dir out -- --locked
sha256sum out/rebasing_coin.so
```

This fetches what's on Solana, for comparison:

```
solana program dump -u mainnet-beta CBmvuecxKJARsutroUVTKmLsJPrNzs7uvKyF7rL7eohn chain.so
cmp out/rebasing_coin.so chain.so
```

The lines with only `//` held test network settings that were never part of this program. They're kept so the line numbers, which end up in the built file, stay the same.
