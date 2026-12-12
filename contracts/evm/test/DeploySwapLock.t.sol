// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {Test} from "forge-std/Test.sol";
import {SwapLock} from "../src/SwapLock.sol";
import {DeploySwapLock} from "../script/DeploySwapLock.s.sol";

/// The deployment script: Sepolia's allowlist and default caps, the main network's refusal without
/// explicit caps, and no other chain.
contract DeploySwapLockTest is Test {
    address internal constant SEPOLIA_USDC = 0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238;

    function test_sepolia_deploysEthAndCirclesUsdcWithSmallCaps() public {
        vm.chainId(11_155_111);
        // The token must have code (the constructor checks it).
        vm.etch(SEPOLIA_USDC, hex"00");
        DeploySwapLock script = new DeploySwapLock();
        SwapLock lock = script.run();
        (bool ethOk, uint256 ethPer, uint256 ethTotal) = lock.caps(address(0));
        assertTrue(ethOk);
        assertEq(ethPer, 1 ether);
        assertEq(ethTotal, 10 ether);
        (bool usdcOk, uint256 usdcPer, uint256 usdcTotal) = lock.caps(SEPOLIA_USDC);
        assertTrue(usdcOk);
        assertEq(usdcPer, 1_000e6);
        assertEq(usdcTotal, 10_000e6);
        (bool other,,) = lock.caps(address(0xdAC17F958D2ee523a2206206994597C13D831ec7));
        assertFalse(other, "no USDT on the testnet");
    }

    function test_mainnet_needsEveryCap() public {
        vm.chainId(1);
        DeploySwapLock script = new DeploySwapLock();
        vm.expectRevert();
        script.allowlist();
    }

    function test_otherChains_refused() public {
        vm.chainId(5);
        DeploySwapLock script = new DeploySwapLock();
        vm.expectRevert(bytes("DeploySwapLock: only Sepolia (11155111) or the main network (1)"));
        script.allowlist();
    }
}
