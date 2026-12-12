// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {SwapLock} from "../src/SwapLock.sol";
import {SwapLockBase} from "./SwapLockBase.sol";

contract SwapLockFuzzTest is SwapLockBase {
    /// Changing any one field, or the memo, changes the id: a lock is named by all of it.
    function testFuzz_idBindsEveryField(uint8 which, uint256 delta, bytes calldata otherMemo) public {
        delta = bound(delta, 1, type(uint160).max);
        L memory a = ethLock(1 ether);
        L memory b = ethLock(1 ether);
        uint256 w = which % 8;
        if (w == 0) b.token = address(uint160(a.token) ^ uint160(delta));
        else if (w == 1) b.amount = a.amount ^ delta;
        else if (w == 2) b.recipient = address(uint160(a.recipient) ^ uint160(delta));
        else if (w == 3) b.refundTo = address(uint160(a.refundTo) ^ uint160(delta));
        else if (w == 4) b.hashlock = a.hashlock ^ bytes32(delta);
        else if (w == 5) b.timelock = a.timelock ^ delta;
        else if (w == 6) {
            vm.assume(keccak256(otherMemo) != keccak256(a.memo));
            b.memo = otherMemo;
        } else {
            // The same fields under another chain id.
            bytes32 before = idOf(swap, a);
            uint256 chain = bound(delta, 2, type(uint64).max);
            vm.assume(chain != block.chainid);
            vm.chainId(chain);
            assertTrue(idOf(swap, a) != before);
            return;
        }
        assertTrue(idOf(swap, a) != idOf(swap, b));
    }

    /// A lock created with one memo is not reachable with another memo's hash.
    function testFuzz_wrongMemoHashFindsNoLock(bytes calldata otherMemo) public {
        vm.assume(keccak256(otherMemo) != keccak256(memo));
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        // A separate struct: `L memory w = l` would alias `l` and change its memo too.
        L memory w = ethLock(1 ether);
        w.memo = otherMemo;
        vm.expectRevert(SwapLock.NotLocked.selector);
        claimAs(swap, maker, w, X);
        claimAs(swap, maker, l, X);
    }

    /// Only the preimage of the hash lock claims.
    function testFuzz_claimNeedsPreimage(bytes32 x, bytes32 y) public {
        vm.assume(x != y);
        L memory l = ethLock(1 ether);
        l.hashlock = sha256(abi.encodePacked(x));
        bytes32 id = lockAs(taker, l);
        vm.expectRevert(SwapLock.BadPreimage.selector);
        claimAs(swap, stranger, l, y);
        claimAs(swap, stranger, l, x);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Claimed));
    }

    /// No refund before the timelock, by anyone; from the timelock on, anyone can.
    function testFuzz_noEarlyRefund(uint256 lead, uint256 early, address caller) public {
        vm.assume(caller != address(0));
        lead = bound(lead, 1 hours, 30 days);
        L memory l = ethLock(1 ether);
        l.timelock = block.timestamp + lead;
        bytes32 id = lockAs(taker, l);
        early = bound(early, 0, lead - 1);
        vm.warp(block.timestamp + early);
        vm.expectRevert(SwapLock.TooEarly.selector);
        refundAs(swap, caller, l);
        vm.warp(l.timelock);
        refundAs(swap, caller, l);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Refunded));
    }

    /// A lock is accepted exactly when its timelock is between now + 1 hour and now + 30 days.
    function testFuzz_timelockBounds(uint256 t) public {
        t = bound(t, 0, block.timestamp + 60 days);
        L memory l = ethLock(1 ether);
        l.timelock = t;
        bool inRange = t >= block.timestamp + 1 hours && t <= block.timestamp + 30 days;
        if (!inRange) vm.expectRevert(SwapLock.TimelockOutOfRange.selector);
        lockAs(taker, l);
    }

    /// Amounts within the caps lock and pay back exactly; above, they are refused.
    function testFuzz_capsAndExactPayout(uint256 amount) public {
        amount = bound(amount, 1, USD_TOTAL);
        L memory l = usdcLock(amount);
        if (amount > USD_PER_LOCK) {
            vm.startPrank(maker);
            usdc.approve(address(swap), amount);
            vm.expectRevert(SwapLock.CapExceeded.selector);
            swap.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
            vm.stopPrank();
            return;
        }
        uint256 before = usdc.balanceOf(taker);
        lockAs(maker, l);
        claimAs(swap, taker, l, X);
        assertEq(usdc.balanceOf(taker), before + amount);
        assertEq(usdc.balanceOf(address(swap)), 0);
    }
}
