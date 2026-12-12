// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {Script, console2} from "forge-std/Script.sol";
import {SwapLock} from "../src/SwapLock.sol";

/// @notice Deploys `SwapLock` on Sepolia (chain id 11155111) or the main network (chain id 1) and prints the
/// values the maker kit's `[ethereum]` section and the wallet's deployment file need.
///
/// The allowlist is fixed per network: Sepolia ETH and Circle's USDC; main ETH, Circle's USDC and Tether's
/// USDT. The caps are immutable. Sepolia has small defaults; the main network has none, so every cap must
/// be given:
///
///   SWAPLOCK_ETH_PER_LOCK, SWAPLOCK_ETH_TOTAL     wei
///   SWAPLOCK_USDC_PER_LOCK, SWAPLOCK_USDC_TOTAL   USDC base units (6 decimals)
///   SWAPLOCK_USDT_PER_LOCK, SWAPLOCK_USDT_TOTAL   USDT base units (6 decimals, main only)
///
/// The deploying key never appears here: forge takes it from its own flags (`--account`, `--ledger`, or
/// `--private-key`). See README.md, "Deploying".
contract DeploySwapLock is Script {
    uint256 internal constant SEPOLIA = 11_155_111;
    uint256 internal constant MAINNET = 1;

    address internal constant ETH = address(0);
    address internal constant SEPOLIA_USDC = 0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238;
    address internal constant MAINNET_USDC = 0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48;
    address internal constant MAINNET_USDT = 0xdAC17F958D2ee523a2206206994597C13D831ec7;

    function run() external returns (SwapLock lock) {
        (address[] memory tokens, uint256[] memory perLock, uint256[] memory total) = allowlist();
        vm.startBroadcast();
        lock = new SwapLock(tokens, perLock, total);
        vm.stopBroadcast();
        report(lock, tokens);
    }

    /// @notice The allowlist and caps of this chain.
    function allowlist()
        public
        view
        returns (address[] memory tokens, uint256[] memory perLock, uint256[] memory total)
    {
        if (block.chainid == SEPOLIA) {
            tokens = new address[](2);
            perLock = new uint256[](2);
            total = new uint256[](2);
            tokens[0] = ETH;
            perLock[0] = vm.envOr("SWAPLOCK_ETH_PER_LOCK", uint256(1 ether));
            total[0] = vm.envOr("SWAPLOCK_ETH_TOTAL", uint256(10 ether));
            tokens[1] = SEPOLIA_USDC;
            perLock[1] = vm.envOr("SWAPLOCK_USDC_PER_LOCK", uint256(1_000e6));
            total[1] = vm.envOr("SWAPLOCK_USDC_TOTAL", uint256(10_000e6));
        } else if (block.chainid == MAINNET) {
            tokens = new address[](3);
            perLock = new uint256[](3);
            total = new uint256[](3);
            tokens[0] = ETH;
            perLock[0] = vm.envUint("SWAPLOCK_ETH_PER_LOCK");
            total[0] = vm.envUint("SWAPLOCK_ETH_TOTAL");
            tokens[1] = MAINNET_USDC;
            perLock[1] = vm.envUint("SWAPLOCK_USDC_PER_LOCK");
            total[1] = vm.envUint("SWAPLOCK_USDC_TOTAL");
            tokens[2] = MAINNET_USDT;
            perLock[2] = vm.envUint("SWAPLOCK_USDT_PER_LOCK");
            total[2] = vm.envUint("SWAPLOCK_USDT_TOTAL");
        } else {
            revert("DeploySwapLock: only Sepolia (11155111) or the main network (1)");
        }
    }

    /// @notice Print what the maker kit and the wallet pin: the address, the runtime code hash, the
    /// deployment's block and the tokens.
    function report(SwapLock lock, address[] memory tokens) internal view {
        console2.log("SwapLock deployed");
        console2.log("chain_id   ", block.chainid);
        console2.log("contract   ", address(lock));
        console2.log("code_hash  ", vm.toString(keccak256(address(lock).code)));
        console2.log("from_block ", block.number);
        for (uint256 i; i < tokens.length; ++i) {
            (bool allowed, uint256 perLock, uint256 total) = lock.caps(tokens[i]);
            require(allowed, "DeploySwapLock: a token is not allowed after deployment");
            console2.log("token      ", tokens[i]);
            console2.log("  per lock ", perLock);
            console2.log("  total    ", total);
        }
    }
}
