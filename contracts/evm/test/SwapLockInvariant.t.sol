// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {Test} from "forge-std/Test.sol";
import {SwapLock} from "../src/SwapLock.sol";
import {MockERC20} from "./mocks/Tokens.sol";
import {Reverter} from "./mocks/Recipients.sol";

/// @notice Drives SwapLock with random locks, claims (right and wrong preimages), refunds (early
/// and on time), releases, withdrawals and time jumps, over ETH and a token, with recipients that
/// refuse payment. Ghost state records what the invariants check.
contract Handler is Test {
    SwapLock public immutable swap;
    MockERC20 public immutable token;
    address[] public actors;

    struct Lock {
        address token;
        uint256 amount;
        address recipient;
        address refundTo;
        bytes32 hashlock;
        uint256 timelock;
        bytes32 memoHash;
        bytes32 preimage;
        bytes32 id;
    }

    Lock[] public locks;
    /// How many times each id reached a terminal state through a successful call.
    mapping(bytes32 => uint256) public ends;
    /// The terminal status recorded when it was reached.
    mapping(bytes32 => SwapLock.Status) public terminal;
    /// Set if a refund ever succeeded before its timelock.
    bool public earlyRefund;
    /// Set if a release ever succeeded from someone other than the recipient.
    bool public foreignRelease;
    /// Set if a claim ever succeeded with a wrong preimage.
    bool public wrongPreimage;

    constructor(SwapLock swap_, MockERC20 token_) {
        swap = swap_;
        token = token_;
        actors.push(makeAddr("alice"));
        actors.push(makeAddr("bob"));
        actors.push(address(new Reverter()));
        actors.push(address(new Reverter()));
        for (uint256 i; i < actors.length; i++) {
            vm.deal(actors[i], 1_000 ether);
            token_.mint(actors[i], 1e15);
        }
    }

    function locksLength() external view returns (uint256) {
        return locks.length;
    }

    function actorsLength() external view returns (uint256) {
        return actors.length;
    }

    function lock(uint256 seed, uint256 amount, uint256 lead, bytes calldata memo) external {
        if (memo.length > 128) memo = memo[:128];
        Lock memory l;
        l.token = (seed >> 24) % 2 == 0 ? address(0) : address(token);
        l.amount = bound(amount, 1, l.token == address(0) ? 12 ether : 1_200e6);
        l.recipient = actors[(seed >> 8) % actors.length];
        l.refundTo = actors[(seed >> 16) % actors.length];
        l.preimage = keccak256(abi.encode(seed, locks.length));
        l.hashlock = sha256(abi.encodePacked(l.preimage));
        l.timelock = block.timestamp + bound(lead, 1 hours, 30 days);
        l.memoHash = keccak256(memo);
        l.id = _lock(actors[seed % 2], l, memo); // only EOAs lock
        if (l.id != bytes32(0)) locks.push(l);
    }

    function _lock(address who, Lock memory l, bytes calldata memo) internal returns (bytes32 id) {
        vm.startPrank(who);
        uint256 value;
        if (l.token == address(0)) value = l.amount;
        else token.approve(address(swap), l.amount);
        try swap.lock{value: value}(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, memo) returns (
            bytes32 i
        ) {
            id = i;
        } catch {}
        vm.stopPrank();
    }

    function claim(uint256 i, bool right, uint256 callerSeed) external {
        if (locks.length == 0) return;
        Lock memory l = locks[i % locks.length];
        bytes32 x = right ? l.preimage : keccak256(abi.encode(l.preimage));
        vm.prank(actors[callerSeed % actors.length]);
        try swap.claim(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memoHash, x) {
            if (!right) wrongPreimage = true;
            _end(l.id, SwapLock.Status.Claimed);
        } catch {}
    }

    function refund(uint256 i, uint256 callerSeed) external {
        if (locks.length == 0) return;
        Lock memory l = locks[i % locks.length];
        vm.prank(actors[callerSeed % actors.length]);
        try swap.refund(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memoHash) {
            if (block.timestamp < l.timelock) earlyRefund = true;
            _end(l.id, SwapLock.Status.Refunded);
        } catch {}
    }

    function release(uint256 i, uint256 callerSeed) external {
        if (locks.length == 0) return;
        Lock memory l = locks[i % locks.length];
        address caller = actors[callerSeed % actors.length];
        vm.prank(caller);
        try swap.release(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memoHash) {
            if (caller != l.recipient) foreignRelease = true;
            _end(l.id, SwapLock.Status.Refunded);
        } catch {}
    }

    function withdraw(uint256 who, uint256 to, bool eth) external {
        address owner = actors[who % actors.length];
        vm.prank(owner);
        try swap.withdraw(eth ? address(0) : address(token), actors[to % 2]) {} catch {}
    }

    function warp(uint256 secs) external {
        vm.warp(block.timestamp + bound(secs, 0, 10 days));
    }

    function _end(bytes32 id, SwapLock.Status s) internal {
        ends[id] += 1;
        terminal[id] = s;
    }
}

contract SwapLockInvariantTest is Test {
    SwapLock internal swap;
    MockERC20 internal token;
    Handler internal handler;

    function setUp() public {
        vm.warp(1_800_000_000);
        token = new MockERC20("USD Coin", "USDC", 6);
        address[] memory t = new address[](2);
        uint256[] memory p = new uint256[](2);
        uint256[] memory m = new uint256[](2);
        (t[0], p[0], m[0]) = (address(0), 10 ether, 30 ether);
        (t[1], p[1], m[1]) = (address(token), 1_000e6, 3_000e6);
        swap = new SwapLock(t, p, m);
        handler = new Handler(swap, token);
        targetContract(address(handler));
    }

    function _owed(address t) internal view returns (uint256 sum) {
        for (uint256 i; i < handler.actorsLength(); i++) {
            sum += swap.owed(handler.actors(i), t);
        }
    }

    /// Every unit the contract holds is either locked or owed: nothing is stuck, nothing missing.
    function invariant_balanceIsLockedPlusOwed() public view {
        assertEq(address(swap).balance, swap.locked(address(0)) + _owed(address(0)));
        assertEq(token.balanceOf(address(swap)), swap.locked(address(token)) + _owed(address(token)));
    }

    /// The exposure caps hold at every moment.
    function invariant_lockedWithinCaps() public view {
        assertLe(swap.locked(address(0)), 30 ether);
        assertLe(swap.locked(address(token)), 3_000e6);
    }

    /// Each lock ends once: claimed XOR refunded, and a terminal status never changes.
    function invariant_eachIdEndsOnce() public view {
        uint256 open;
        for (uint256 i; i < handler.locksLength(); i++) {
            (address t, uint256 amount,,,,,,, bytes32 id) = handler.locks(i);
            uint256 ends = handler.ends(id);
            assertLe(ends, 1, "an id ended twice");
            SwapLock.Status s = swap.status(id);
            if (ends == 1) {
                assertEq(uint8(s), uint8(handler.terminal(id)), "a terminal status changed");
            } else {
                assertEq(uint8(s), uint8(SwapLock.Status.Locked));
                if (t == address(0)) open += amount;
            }
        }
        assertEq(open, swap.locked(address(0)), "locked ETH is the sum of open ETH locks");
    }

    /// No refund before the timelock; no release but by the recipient; no claim without the
    /// preimage.
    function invariant_noEarlyRefundForeignReleaseOrWrongPreimage() public view {
        assertFalse(handler.earlyRefund());
        assertFalse(handler.foreignRelease());
        assertFalse(handler.wrongPreimage());
    }
}
