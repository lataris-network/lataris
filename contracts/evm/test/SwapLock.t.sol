// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {SwapLock} from "../src/SwapLock.sol";
import {SwapLockBase} from "./SwapLockBase.sol";
import {
    MockERC20,
    MockUSDT,
    MockFeeOnTransfer,
    MockBlacklist,
    MockFalseReturn,
    MockReturnBomb,
    MockGasBurningToken
} from "./mocks/Tokens.sol";
import {Reverter, GasBurner, GasHungry, ReentrantRecipient} from "./mocks/Recipients.sol";

contract SwapLockTest is SwapLockBase {
    event Locked(
        bytes32 indexed id,
        bytes32 indexed hashlock,
        address indexed recipient,
        address token,
        uint256 amount,
        address refundTo,
        uint256 timelock,
        bytes memo
    );
    event Claimed(bytes32 indexed id, bytes32 preimage);
    event Refunded(bytes32 indexed id);
    event Released(bytes32 indexed id);
    event Credited(address indexed to, address indexed token, uint256 amount);
    event Withdrawn(address indexed owner, address indexed token, address to, uint256 amount);

    // ----- constructor and views -----

    function test_constants() public view {
        assertEq(swap.ETH(), address(0));
        assertEq(swap.MIN_TIMELOCK(), 1 hours);
        assertEq(swap.MAX_TIMELOCK(), 30 days);
        assertEq(swap.MAX_MEMO(), 128);
        assertEq(swap.ETH_PUSH_GAS(), 50_000);
        assertEq(swap.TOKEN_PUSH_GAS(), 100_000);
    }

    function test_caps_view() public view {
        (bool ok, uint256 p, uint256 m) = swap.caps(ETH);
        assertTrue(ok);
        assertEq(p, ETH_PER_LOCK);
        assertEq(m, ETH_TOTAL);
        (ok, p, m) = swap.caps(address(usdc));
        assertTrue(ok);
        assertEq(p, USD_PER_LOCK);
        assertEq(m, USD_TOTAL);
        (ok, p, m) = swap.caps(address(usdt));
        assertTrue(ok);
        (ok, p, m) = swap.caps(address(0xBEEF));
        assertFalse(ok);
        assertEq(p, 0);
        assertEq(m, 0);
    }

    function test_constructor_refusesBadConfig() public {
        address[] memory none = new address[](0);
        uint256[] memory zero = new uint256[](0);
        vm.expectRevert(SwapLock.BadConfig.selector);
        new SwapLock(none, zero, zero);

        address[] memory four = new address[](4);
        uint256[] memory fourU = new uint256[](4);
        four[1] = address(usdc);
        four[2] = address(usdt);
        four[3] = address(new MockERC20("a", "a", 6));
        for (uint256 i; i < 4; i++) fourU[i] = 1;
        vm.expectRevert(SwapLock.BadConfig.selector);
        new SwapLock(four, fourU, fourU);

        address[] memory two = new address[](2);
        uint256[] memory one = new uint256[](1);
        one[0] = 1;
        two[1] = address(usdc);
        vm.expectRevert(SwapLock.BadConfig.selector);
        new SwapLock(two, one, one);

        uint256[] memory twoU = new uint256[](2);
        twoU[0] = 1;
        twoU[1] = 1;
        two[1] = ETH;
        vm.expectRevert(SwapLock.BadConfig.selector); // a token twice
        new SwapLock(two, twoU, twoU);

        vm.expectRevert(SwapLock.BadConfig.selector); // per-lock cap 0
        deploy1(ETH, 0, 1);
        vm.expectRevert(SwapLock.BadConfig.selector); // per-lock above total
        deploy1(ETH, 2, 1);
        vm.expectRevert(SwapLock.BadConfig.selector); // a token without code
        deploy1(address(0xBEEF), 1, 1);
    }

    // ----- lock -----

    function test_lockEth_emitsLockedWithLockId() public {
        L memory l = ethLock(1 ether);
        bytes32 want = idOf(swap, l);
        vm.expectEmit(address(swap));
        emit Locked(want, l.hashlock, l.recipient, ETH, 1 ether, l.refundTo, l.timelock, l.memo);
        bytes32 id = lockAs(taker, l);
        assertEq(id, want);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Locked));
        assertEq(swap.locked(ETH), 1 ether);
        assertEq(address(swap).balance, 1 ether);
    }

    function test_lockId_isTheDocumentedHash() public view {
        L memory l = ethLock(1 ether);
        bytes32 want = keccak256(
            abi.encode(
                block.chainid, address(swap), l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, keccak256(l.memo)
            )
        );
        assertEq(idOf(swap, l), want);
    }

    function test_lockId_dependsOnChainAndContract() public {
        L memory l = ethLock(1 ether);
        bytes32 a = idOf(swap, l);
        SwapLock other = deploy3(address(usdc), address(usdt));
        assertTrue(idOf(other, l) != a, "another contract");
        vm.chainId(11155111);
        assertTrue(idOf(swap, l) != a, "another chain");
    }

    function test_lockToken_pullsExactAmount() public {
        L memory l = usdcLock(500e6);
        uint256 before = usdc.balanceOf(maker);
        bytes32 id = lockAs(maker, l);
        assertEq(usdc.balanceOf(maker), before - 500e6);
        assertEq(usdc.balanceOf(address(swap)), 500e6);
        assertEq(swap.locked(address(usdc)), 500e6);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Locked));
    }

    function test_lock_refusesNotAllowlisted() public {
        MockERC20 other = new MockERC20("x", "x", 6);
        other.mint(taker, 1e6);
        L memory l = usdcLock(1e6);
        l.token = address(other);
        vm.startPrank(taker);
        other.approve(address(swap), 1e6);
        vm.expectRevert(SwapLock.NotAllowed.selector);
        swap.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        vm.stopPrank();
    }

    function test_lock_refusesZeroAmount() public {
        L memory l = ethLock(0);
        vm.expectRevert(SwapLock.ZeroAmount.selector);
        lockAs(taker, l);
    }

    function test_lock_refusesZeroAddresses() public {
        L memory l = ethLock(1 ether);
        l.recipient = address(0);
        vm.expectRevert(SwapLock.ZeroAddress.selector);
        lockAs(taker, l);
        l = ethLock(1 ether);
        l.refundTo = address(0);
        vm.expectRevert(SwapLock.ZeroAddress.selector);
        lockAs(taker, l);
    }

    function test_lock_memoUpTo128() public {
        L memory l = ethLock(1 ether);
        l.memo = new bytes(128);
        lockAs(taker, l);
        l.memo = new bytes(129);
        vm.expectRevert(SwapLock.MemoTooLong.selector);
        lockAs(taker, l);
    }

    function test_lock_timelockBounds() public {
        L memory l = ethLock(1 ether);
        l.timelock = block.timestamp + 1 hours - 1;
        vm.expectRevert(SwapLock.TimelockOutOfRange.selector);
        lockAs(taker, l);
        l.timelock = block.timestamp + 30 days + 1;
        vm.expectRevert(SwapLock.TimelockOutOfRange.selector);
        lockAs(taker, l);
        l.timelock = block.timestamp + 1 hours;
        lockAs(taker, l);
        l.timelock = block.timestamp + 30 days;
        lockAs(taker, l);
    }

    function test_lock_refusesOverPerLockCap() public {
        // Built before expectRevert: the hash lock's sha256 is a call of its own.
        L memory over = ethLock(ETH_PER_LOCK + 1);
        vm.expectRevert(SwapLock.CapExceeded.selector);
        lockAs(taker, over);
        lockAs(taker, ethLock(ETH_PER_LOCK));
    }

    function test_lock_refusesOverTotalCap() public {
        L memory first = ethLock(10 ether);
        lockAs(taker, first);
        L memory l = ethLock(10 ether);
        l.memo = hex"02";
        lockAs(taker, l);
        l.memo = hex"03";
        l.amount = 1;
        vm.expectRevert(SwapLock.CapExceeded.selector);
        lockAs(taker, l);
        // A refund frees room again.
        vm.warp(first.timelock);
        refundAs(swap, stranger, first);
        l.timelock = block.timestamp + 7 hours;
        lockAs(taker, l);
        assertEq(swap.locked(ETH), 10 ether + 1);
    }

    function test_lock_refusesDuplicate() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        vm.expectRevert(SwapLock.Duplicate.selector);
        lockAs(taker, l);
    }

    function test_lock_refusesWrongValue() public {
        L memory l = ethLock(1 ether);
        vm.prank(taker);
        vm.expectRevert(SwapLock.BadValue.selector);
        swap.lock{value: 1 ether - 1}(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        l = usdcLock(1e6);
        vm.startPrank(maker);
        usdc.approve(address(swap), 1e6);
        vm.expectRevert(SwapLock.BadValue.selector);
        swap.lock{value: 1}(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        vm.stopPrank();
    }

    function test_lock_refusesFeeOnTransfer() public {
        MockFeeOnTransfer fee = new MockFeeOnTransfer();
        SwapLock s = deploy1(address(fee), 1e30, 1e30);
        fee.mint(taker, 1e18);
        L memory l = ethLock(1e18);
        l.token = address(fee);
        vm.startPrank(taker);
        fee.approve(address(s), 1e18);
        vm.expectRevert(SwapLock.FeeOnTransfer.selector);
        s.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        vm.stopPrank();
    }

    function test_lock_refusesWithoutAllowance() public {
        L memory l = usdcLock(1e6);
        vm.prank(maker);
        vm.expectRevert();
        swap.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
    }

    // ----- claim -----

    function test_claimEth_anyonePaysRecipient() public {
        L memory l = ethLock(1 ether);
        bytes32 id = lockAs(taker, l);
        uint256 before = maker.balance;
        vm.expectEmit(address(swap));
        emit Claimed(id, X);
        claimAs(swap, stranger, l, X);
        assertEq(maker.balance, before + 1 ether);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Claimed));
        assertEq(swap.locked(ETH), 0);
        assertEq(address(swap).balance, 0);
    }

    function test_claimToken_paysRecipient() public {
        L memory l = usdcLock(700e6);
        lockAs(maker, l);
        uint256 before = usdc.balanceOf(taker);
        claimAs(swap, taker, l, X);
        assertEq(usdc.balanceOf(taker), before + 700e6);
        assertEq(swap.locked(address(usdc)), 0);
    }

    function test_claim_refusesWrongPreimage() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        vm.expectRevert(SwapLock.BadPreimage.selector);
        claimAs(swap, maker, l, bytes32(uint256(X) ^ 1));
        // keccak instead of SHA-256 is not the hash lock either.
        L memory k = ethLock(1 ether);
        k.hashlock = keccak256(abi.encodePacked(X));
        k.memo = hex"09";
        lockAs(taker, k);
        vm.expectRevert(SwapLock.BadPreimage.selector);
        claimAs(swap, maker, k, X);
    }

    function test_claim_twiceReverts() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        claimAs(swap, maker, l, X);
        vm.expectRevert(SwapLock.NotLocked.selector);
        claimAs(swap, maker, l, X);
    }

    function test_claim_unknownLockReverts() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        l.amount = 2 ether; // not the lock's fields: another id
        vm.expectRevert(SwapLock.NotLocked.selector);
        claimAs(swap, maker, l, X);
    }

    function test_claim_afterRefundReverts() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        vm.warp(l.timelock);
        refundAs(swap, taker, l);
        vm.expectRevert(SwapLock.NotLocked.selector);
        claimAs(swap, maker, l, X);
    }

    function test_claim_afterTimelockWhileNotRefunded() public {
        L memory l = ethLock(1 ether);
        bytes32 id = lockAs(taker, l);
        vm.warp(l.timelock + 1 days);
        claimAs(swap, maker, l, X);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Claimed));
    }

    // ----- refund and release -----

    function test_refund_beforeTimelockReverts_atTimelockPays() public {
        L memory l = ethLock(1 ether);
        bytes32 id = lockAs(taker, l);
        vm.warp(l.timelock - 1);
        vm.expectRevert(SwapLock.TooEarly.selector);
        refundAs(swap, taker, l);
        vm.warp(l.timelock);
        uint256 before = taker.balance;
        vm.expectEmit(address(swap));
        emit Refunded(id);
        refundAs(swap, stranger, l); // anyone may send it; it pays refundTo
        assertEq(taker.balance, before + 1 ether);
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Refunded));
        assertEq(swap.locked(ETH), 0);
    }

    function test_refundToken_pays() public {
        L memory l = usdcLock(100e6);
        lockAs(maker, l);
        uint256 before = usdc.balanceOf(maker);
        vm.warp(l.timelock);
        refundAs(swap, maker, l);
        assertEq(usdc.balanceOf(maker), before + 100e6);
    }

    function test_refund_twiceAndAfterClaimRevert() public {
        L memory l = ethLock(1 ether);
        lockAs(taker, l);
        vm.warp(l.timelock);
        refundAs(swap, taker, l);
        vm.expectRevert(SwapLock.NotLocked.selector);
        refundAs(swap, taker, l);
        L memory c = ethLock(1 ether);
        c.memo = hex"07";
        lockAs(taker, c);
        claimAs(swap, maker, c, X);
        vm.warp(c.timelock);
        vm.expectRevert(SwapLock.NotLocked.selector);
        refundAs(swap, taker, c);
    }

    function test_release_byRecipientOnly() public {
        L memory l = ethLock(1 ether);
        bytes32 id = lockAs(taker, l);
        vm.expectRevert(SwapLock.NotRecipient.selector);
        releaseAs(swap, taker, l);
        vm.expectRevert(SwapLock.NotRecipient.selector);
        releaseAs(swap, stranger, l);
        uint256 before = taker.balance;
        vm.expectEmit(address(swap));
        emit Released(id);
        releaseAs(swap, maker, l);
        assertEq(taker.balance, before + 1 ether, "back to refundTo before the timelock");
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Refunded));
        vm.expectRevert(SwapLock.NotLocked.selector);
        claimAs(swap, maker, l, X);
    }

    // ----- pushes that fail: credited, then pulled -----

    function test_pushToReverter_creditsOwed_thenWithdrawTo() public {
        Reverter r = new Reverter();
        L memory l = ethLock(1 ether);
        l.recipient = address(r);
        lockAs(taker, l);
        vm.expectEmit(address(swap));
        emit Credited(address(r), ETH, 1 ether);
        claimAs(swap, stranger, l, X);
        assertEq(swap.owed(address(r), ETH), 1 ether);
        assertEq(swap.locked(ETH), 0);
        assertEq(address(swap).balance, 1 ether);
        address dest = makeAddr("dest");
        vm.expectEmit(address(swap));
        emit Withdrawn(address(r), ETH, dest, 1 ether);
        vm.prank(address(r));
        swap.withdraw(ETH, dest);
        assertEq(dest.balance, 1 ether);
        assertEq(swap.owed(address(r), ETH), 0);
        assertEq(address(swap).balance, 0);
    }

    function test_pushToGasBurner_creditsOwed() public {
        GasBurner g = new GasBurner();
        L memory l = ethLock(1 ether);
        l.refundTo = address(g);
        lockAs(taker, l);
        vm.warp(l.timelock);
        refundAs(swap, stranger, l);
        assertEq(swap.owed(address(g), ETH), 1 ether);
    }

    function test_pushToBlacklisted_creditsOwed_withdrawElsewhere() public {
        MockBlacklist b = new MockBlacklist();
        SwapLock s = deploy1(address(b), 1e12, 1e12);
        b.mint(maker, 1e9);
        L memory l = usdcLock(1e9);
        l.token = address(b);
        lockAs(s, maker, l);
        b.setBlocked(taker, true);
        claimAs(s, stranger, l, X);
        assertEq(s.owed(taker, address(b)), 1e9);
        address other = makeAddr("taker's other address");
        vm.prank(taker);
        s.withdraw(address(b), other);
        assertEq(b.balanceOf(other), 1e9);
    }

    function test_issuerFreezesContract_fundsStayAccounted() public {
        MockBlacklist b = new MockBlacklist();
        SwapLock s = deploy1(address(b), 1e12, 1e12);
        b.mint(maker, 1e9);
        L memory l = usdcLock(1e9);
        l.token = address(b);
        lockAs(s, maker, l);
        b.setBlocked(address(s), true);
        claimAs(s, stranger, l, X); // the push fails: credited, never lost
        assertEq(s.owed(taker, address(b)), 1e9);
        vm.prank(taker);
        vm.expectRevert(bytes("blacklisted"));
        s.withdraw(address(b), taker);
        b.setBlocked(address(s), false);
        vm.prank(taker);
        s.withdraw(address(b), taker);
        assertEq(b.balanceOf(taker), 1e9);
    }

    function test_tokenReturningFalse_creditsOwed() public {
        MockFalseReturn f = new MockFalseReturn();
        SwapLock s = deploy1(address(f), 1e12, 1e12);
        f.mint(maker, 1e6);
        L memory l = usdcLock(1e6);
        l.token = address(f);
        lockAs(s, maker, l);
        f.setFail(true);
        claimAs(s, taker, l, X);
        assertEq(s.owed(taker, address(f)), 1e6);
        assertEq(f.balanceOf(taker), 0);
    }

    function test_tokenBurningGas_creditsOwed() public {
        MockGasBurningToken g = new MockGasBurningToken();
        SwapLock s = deploy1(address(g), 1e12, 1e12);
        g.mint(maker, 1e6);
        L memory l = usdcLock(1e6);
        l.token = address(g);
        lockAs(s, maker, l);
        g.setBurn(true);
        claimAs(s, taker, l, X);
        assertEq(s.owed(taker, address(g)), 1e6);
    }

    function test_tokenReturnBomb_paysWithBoundedGas() public {
        MockReturnBomb t = new MockReturnBomb();
        SwapLock s = deploy1(address(t), 1e12, 1e12);
        t.mint(maker, 1e6);
        L memory l = usdcLock(1e6);
        l.token = address(t);
        lockAs(s, maker, l);
        uint256 g = gasleft();
        claimAs(s, taker, l, X);
        assertLt(g - gasleft(), 200_000, "a large return is not copied");
        assertEq(t.balanceOf(taker), 1e6);
        assertEq(s.owed(taker, address(t)), 0);
    }

    function test_starvedPush_revertsInsteadOfCrediting() public {
        GasHungry h = new GasHungry();
        bool sawInsufficient;
        bool sawSuccess;
        for (uint256 gas = 60_000; gas <= 160_000; gas += 2_000) {
            uint256 snap = vm.snapshotState();
            L memory l = ethLock(1 ether);
            l.recipient = address(h);
            lockAs(taker, l);
            (bool ok, bytes memory ret) = address(swap).call{gas: gas}(claimData(l, X));
            if (ok) {
                sawSuccess = true;
                assertEq(swap.owed(address(h), ETH), 0, "a starved push must never be credited");
                assertEq(address(h).balance, 1 ether);
            } else if (ret.length == 4 && bytes4(ret) == SwapLock.InsufficientGas.selector) {
                sawInsufficient = true;
            }
            vm.revertToState(snap);
        }
        assertTrue(sawInsufficient, "some gas limit starves the push");
        assertTrue(sawSuccess, "enough gas pays");
    }

    function test_withdraw_refusals() public {
        vm.prank(taker);
        vm.expectRevert(SwapLock.NothingOwed.selector);
        swap.withdraw(ETH, taker);
        vm.prank(taker);
        vm.expectRevert(SwapLock.ZeroAddress.selector);
        swap.withdraw(ETH, address(0));
    }

    function test_withdrawToReverter_revertsAndKeepsOwed() public {
        Reverter r = new Reverter();
        L memory l = ethLock(1 ether);
        l.recipient = address(r);
        lockAs(taker, l);
        claimAs(swap, maker, l, X);
        vm.prank(address(r));
        vm.expectRevert(SwapLock.TransferFailed.selector);
        swap.withdraw(ETH, address(r));
        assertEq(swap.owed(address(r), ETH), 1 ether);
    }

    // ----- reentrancy -----

    function test_reentrantClaimFromReceive_isRefused() public {
        ReentrantRecipient rr = new ReentrantRecipient();
        L memory a = ethLock(1 ether);
        a.recipient = address(rr);
        L memory b = ethLock(1 ether);
        b.recipient = address(rr);
        b.memo = hex"0b";
        lockAs(taker, a);
        bytes32 idB = lockAs(taker, b);
        rr.arm(address(swap), claimData(b, X));
        claimAs(swap, stranger, a, X);
        assertFalse(rr.reentered());
        assertEq(swap.owed(address(rr), ETH), 1 ether, "the failed push is credited");
        assertEq(uint8(swap.status(idB)), uint8(SwapLock.Status.Locked), "the inner claim did not run");
    }

    function test_reentrantWithdrawFromReceive_isRefused() public {
        ReentrantRecipient rr = new ReentrantRecipient();
        L memory a = ethLock(1 ether);
        a.recipient = address(rr);
        lockAs(taker, a);
        claimAs(swap, stranger, a, X); // not armed: pays directly
        assertEq(address(rr).balance, 1 ether);
        // Credit it once through a reverting push, then try to withdraw twice.
        L memory b = ethLock(1 ether);
        b.recipient = address(rr);
        b.memo = hex"0c";
        lockAs(taker, b);
        rr.arm(address(swap), abi.encodeCall(SwapLock.withdraw, (ETH, address(rr))));
        claimAs(swap, stranger, b, X); // its receive re-enters withdraw: refused, so credited
        assertEq(swap.owed(address(rr), ETH), 1 ether);
        vm.prank(address(rr));
        vm.expectRevert(SwapLock.TransferFailed.selector); // receive re-enters again and fails
        swap.withdraw(ETH, address(rr));
        assertEq(swap.owed(address(rr), ETH), 1 ether);
    }

    // ----- USDT -----

    function test_usdt_locksClaimsRefunds() public {
        L memory l = usdcLock(300e6);
        l.token = address(usdt);
        l.recipient = maker;
        l.refundTo = taker;
        vm.startPrank(taker);
        usdt.approve(address(swap), 300e6);
        swap.lock(l.token, l.amount, l.recipient, l.refundTo, l.hashlock, l.timelock, l.memo);
        vm.stopPrank();
        claimAs(swap, maker, l, X);
        assertEq(usdt.balanceOf(maker), 300e6);

        L memory r = l;
        r.memo = hex"0d";
        vm.startPrank(taker);
        usdt.approve(address(swap), 100e6);
        vm.expectRevert(bytes("USDT: approve from nonzero")); // the quirk: zero it first
        usdt.approve(address(swap), 200e6);
        usdt.approve(address(swap), 0);
        usdt.approve(address(swap), 200e6);
        r.amount = 200e6;
        swap.lock(r.token, r.amount, r.recipient, r.refundTo, r.hashlock, r.timelock, r.memo);
        vm.stopPrank();
        uint256 before = usdt.balanceOf(taker);
        vm.warp(r.timelock);
        refundAs(swap, stranger, r);
        assertEq(usdt.balanceOf(taker), before + 200e6);
    }

    // ----- memo front-running -----

    function test_frontRun_otherMemo_isAnotherId() public {
        L memory real = ethLock(1 ether);
        L memory fake = ethLock(1 ether);
        fake.memo = hex"01ffffffff";
        bytes32 idFake = lockAs(stranger, fake);
        bytes32 idReal = lockAs(taker, real);
        assertTrue(idFake != idReal);
        assertEq(uint8(swap.status(idReal)), uint8(SwapLock.Status.Locked));
    }

    function test_frontRun_identicalCopy_isAGiftToRefundTo() public {
        L memory l = ethLock(1 ether);
        bytes32 id = lockAs(stranger, l); // the copier pays
        vm.expectRevert(SwapLock.Duplicate.selector);
        lockAs(taker, l);
        uint256 before = taker.balance;
        vm.warp(l.timelock);
        refundAs(swap, taker, l);
        assertEq(taker.balance, before + 1 ether, "the copy refunds to the taker");
        assertEq(uint8(swap.status(id)), uint8(SwapLock.Status.Refunded));
    }

    // ----- no ETH except through lock -----

    function test_plainEthTransferIsRefused() public {
        vm.prank(taker);
        (bool ok,) = address(swap).call{value: 1}("");
        assertFalse(ok);
    }
}
