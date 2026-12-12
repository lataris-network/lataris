# Vendored OpenZeppelin Contracts

Only the files `SafeERC20` and `ReentrancyGuard` need, copied unchanged from the official release:

- Tag: `v5.7.0`
- Commit: `cab19933c33c2ad1d4c7a84864a3601dddfd16f3`
- Tarball: `https://github.com/OpenZeppelin/openzeppelin-contracts/archive/refs/tags/v5.7.0.tar.gz`,
  sha256 `b22c8372c556d64b4f7d614e06e555e181fda90b23f7389ab9e807a5cf59d942`
- Licence: MIT (`LICENSE`, from the same tarball)

`../../scripts/check-vendor.sh` downloads the tag again and compares every file below.

## Files (sha256, path relative to this folder)
```
9c3a75a925a6dac9e88b03cddc58d42fe3131b0aaaad84408521f3f7af2f991b  contracts/interfaces/IERC1363.sol
dfb3f56fa928a7c6cae41a7ce2c86b9210fa18d33fa26389099d66a0fa790368  contracts/interfaces/IERC165.sol
0ef8d844d8e066abd5c0d8cc1c550c89f2628a4ea9c9bb16c7593d4207800ca8  contracts/interfaces/IERC20Metadata.sol
0158e2d3e0e28bedd99eec13dcf1a8aa3a70a5b7e4bb2ad709609c95fcc740d1  contracts/interfaces/IERC20.sol
0b7132f17d14d1d84b41b0bb429be62dafdff00fd3470f68724d8018eb07f57a  contracts/token/ERC20/extensions/IERC20Metadata.sol
01b6f5c4fa45fd38822b286ecef6daf983d27306dd6362496fa71b3e4600b72c  contracts/token/ERC20/IERC20.sol
93685e4e976be584a5e6abfc37376fe17c99bee53e07610efcc1ce51868e90d1  contracts/token/ERC20/utils/SafeERC20.sol
9055c2994b37dea1a41b7b7926dcb510f05dbe2540b0aafc5fbee9558fffd0ca  contracts/utils/introspection/IERC165.sol
94e409e8f6e3184236651a6cc2b1a6a3ea0f0a25eb85b71e524ad5791bb2fbc8  contracts/utils/ReentrancyGuard.sol
75704538dcb223239280c6726d9a31cf769a7816718517c997fc7d63bdb70778  contracts/utils/StorageSlot.sol
20aebc68b11c063133aa2af0ef4bb29875477c6d16d715718f0daec563938b84  LICENSE
```
