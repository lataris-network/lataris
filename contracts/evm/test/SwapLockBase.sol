// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {Test} from "forge-std/Test.sol";
import {SwapLock} from "../src/SwapLock.sol";
import {MockERC20, MockUSDT} from "./mocks/Tokens.sol";

/// @notice One deployment (ETH, a USDC stand-in, a USDT stand-in) and helpers shared by the suites.
abstract contract SwapLockBase is Test {
    address internal constant ETH = address(0);
    uint256 internal constant ETH_PER_LOCK = 10 ether;
    uint256 internal constant ETH_TOTAL = 20 ether;
    uint256 internal constant USD_PER_LOCK = 1_000e6;
    uint256 internal constant USD_TOTAL = 1_500e6;

    SwapLock internal swap;
    MockERC20 internal usdc;
    MockUSDT internal usdt;

    address internal taker = makeAddr("taker");
    address internal maker = makeAddr("maker");
    address internal stranger = makeAddr("stranger");

    bytes32 internal constant X = keccak256("the taker's secret");
    bytes internal memo = hex"01aabbccdd";

    /// The fields of one lock, as SwapLock takes them back.
    struct L {
        address token;
        uint256 amount;
        address recipient;
        address refundTo;
        bytes32 hashlock;
        uint256 timelock;
        bytes memo;
    }

    function setUp() public virtual {
        vm.warp(1_800_000_000);
        usdc = new MockERC20("USD Coin", "USDC", 6);
        usdt = new MockUSDT();
        swap = deploy3(address(usdc), address(usdt));
        vm.deal(taker, 100 ether);
        vm.deal(maker, 100 ether);
        vm.deal(stranger, 100 ether);
        usdc.mint(taker, 10_000e6);
        usdc.mint(maker, 10_000e6);
        usdt.mint(taker, 10_000e6);
    }

    function deploy3(address a, address b) internal returns (SwapLock) {
        address[] memory t = new address[](3);
        uint256[] memory p = new uint256[](3);
        uint256[] memory m = new uint256[](3);
        (t[0], p[0], m[0]) = (ETH, ETH_PER_LOCK, ETH_TOTAL);
        (t[1], p[1], m[1]) = (a, USD_PER_LOCK, USD_TOTAL);
        (t[2], p[2], m[2]) = (b, USD_PER_LOCK, USD_TOTAL);
        return new SwapLock(t, p, m);
    }

    function deploy1(address token, uint256 perLock, uint256 total) internal returns (SwapLock) {
        address[] memory t = new address[](1);
        uint256[] memory p = new uint256[](1);
        uint256[] memory m = new uint256[](1);
        (t[0], p[0], m[0]) = (token, perLock, total);
        return new SwapLock(t, p, m);
    }

    function hl() internal pure returns (bytes32) {
        return sha256(abi.encodePacked(X));
    }

    /// An ETH lock from the taker to the maker, refunding to the taker in 7 hours.
    function ethLock(uint256 amount) internal view returns (L memory) {
        return L(ETH, amount, maker, taker, hl(), block.timestamp + 7 hours, memo);
    }

    /// A USDC lock from the maker to the taker, refunding to the maker in 3 hours, memo empty.
    function usdcLock(uint256 amount) internal view returns (L memory) {
        return L(address(usdc), amount, taker, maker, hl(), block.timestamp + 3 hours, "");
    }

    function lockAs(SwapLock s, address from, L memory l) internal returns (bytes32 id) {
        vm.startPrank(from);
        if (l.token == ETH) {
            id = s.lock{value: l.amount}(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        } else {
            MockERC20(l.token).approve(address(s), l.amount);
            id = s.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        }
        vm.stopPrank();
    }

    function lockAs(address from, L memory l) internal returns (bytes32) {
        return lockAs(swap, from, l);
    }

    function claimAs(SwapLock s, address from, L memory l, bytes32 preimage) internal {
        vm.prank(from);
        s.claim(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo), preimage);
    }

    function refundAs(SwapLock s, address from, L memory l) internal {
        vm.prank(from);
        s.refund(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo));
    }

    function releaseAs(SwapLock s, address from, L memory l) internal {
        vm.prank(from);
        s.release(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo));
    }

    function idOf(SwapLock s, L memory l) internal view returns (bytes32) {
        return s.lockId(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo));
    }

    function claimData(L memory l, bytes32 preimage) internal pure returns (bytes memory) {
        return abi.encodeCall(
            SwapLock.claim, (l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo), preimage)
        );
    }

    function balanceOfToken(address token, address who) internal view returns (uint256) {
        return token == ETH ? who.balance : MockERC20(token).balanceOf(who);
    }
}
