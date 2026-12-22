`limb-vm` adds two 256-bit numbers with a program for its own small register machine. The sum is wrong:

```sh
cargo run
```

prints `00000000_6a47dddd_37c048bf_24000000_7fffffff_1c40d361_2b5c6358_20000000_3ffbfbe6`.

Expected `00000000_6a47dddd_37c048c0_24000000_80000000_1c40d361_2b5c6359_20000000_3ffbfbe6`.

The addition program itself (`ADD_LIMBS`) is right.
