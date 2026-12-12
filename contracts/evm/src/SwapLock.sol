// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title SwapLock: hashed time-locked swaps of ETH and allowlisted ERC-20 tokens
/// @notice The Ethereum side of a Lataris atomic swap (LIP draft `docs/lips/draft-swaps.md`,
/// Ethereum revision). Someone locks `amount` of `token` for `recipient` under a SHA-256 hash
/// lock; anyone who shows the preimage pays the recipient; from `timelock` on, anyone can return
/// the coins to `refundTo`; the recipient can return them early (`release`).
///
/// A lock lives in storage only as `status[id]`: every call that ends a lock passes the lock's
/// fields back, and the contract recomputes `id` from them. `id` binds the chain, this contract,
/// every field and the hash of the memo, so a lock with another memo is another lock.
///
/// The contract has no owner, no upgrade, no fee and no pause. The tokens it accepts and how much
/// of each it may hold are fixed at deployment (immutables, so the runtime code hash pins them).
///
/// Paying out is a push with a gas cap. A push that fails (a recipient contract that refuses ETH
/// or burns gas, a blacklisted address, a token that returns `false`) credits `owed`, which the
/// owed party withdraws to any address: a revealed preimage never leaves coins stranded.
/// @dev Checks, then effects, then interactions; every external mutator is `nonReentrant`.
contract SwapLock is ReentrancyGuard {
    using SafeERC20 for IERC20;

    /// @notice Where a lock stands. `Claimed` and `Refunded` are final.
    enum Status {
        None,
        Locked,
        Claimed,
        Refunded
    }

    /// @notice The token address that stands for ETH.
    address public constant ETH = address(0);
    /// @notice A lock's timelock is at least this far after the block that creates it.
    uint256 public constant MIN_TIMELOCK = 1 hours;
    /// @notice A lock's timelock is at most this far after the block that creates it.
    uint256 public constant MAX_TIMELOCK = 30 days;
    /// @notice The longest memo (the swap memo is 78 bytes).
    uint256 public constant MAX_MEMO = 128;
    /// @notice Gas given to the recipient of an ETH push.
    uint256 public constant ETH_PUSH_GAS = 50_000;
    /// @notice Gas given to a token's `transfer` in a push.
    uint256 public constant TOKEN_PUSH_GAS = 100_000;

    /// @notice The status of each lock id.
    mapping(bytes32 id => Status) public status;
    /// @notice What a failed push left for `owner` to withdraw, per token.
    mapping(address owner => mapping(address token => uint256)) public owed;
    /// @notice What open locks hold, per token.
    mapping(address token => uint256) public locked;

    // The allowlist: up to three tokens with their caps. Slots at `COUNT` and above are never
    // matched (they hold address(0), which is ETH only when it is listed).
    uint256 private immutable COUNT;
    address private immutable TOKEN_0;
    address private immutable TOKEN_1;
    address private immutable TOKEN_2;
    uint256 private immutable PER_LOCK_0;
    uint256 private immutable PER_LOCK_1;
    uint256 private immutable PER_LOCK_2;
    uint256 private immutable TOTAL_0;
    uint256 private immutable TOTAL_1;
    uint256 private immutable TOTAL_2;

    /// @notice A lock was created.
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
    /// @notice A lock was claimed with `preimage` (`sha256(preimage)` is its hash lock).
    event Claimed(bytes32 indexed id, bytes32 preimage);
    /// @notice A lock was refunded after its timelock.
    event Refunded(bytes32 indexed id);
    /// @notice A lock's recipient returned it early to its `refundTo`.
    event Released(bytes32 indexed id);
    /// @notice A push failed; `amount` of `token` is owed to `to`.
    event Credited(address indexed to, address indexed token, uint256 amount);
    /// @notice `owner` withdrew `amount` of `token` it was owed, to `to`.
    event Withdrawn(address indexed owner, address indexed token, address to, uint256 amount);

    /// @notice The allowlist is empty, longer than 3, mismatched, repeats a token, has a zero or
    /// inverted cap, or names a token address without code.
    error BadConfig();
    /// @notice The token is not on the allowlist.
    error NotAllowed();
    /// @notice A lock of nothing.
    error ZeroAmount();
    /// @notice A zero recipient, refund or withdrawal address.
    error ZeroAddress();
    /// @notice The memo is longer than `MAX_MEMO`.
    error MemoTooLong();
    /// @notice The timelock is not between now + `MIN_TIMELOCK` and now + `MAX_TIMELOCK`.
    error TimelockOutOfRange();
    /// @notice The lock is above the token's per-lock cap, or would take the total above its cap.
    error CapExceeded();
    /// @notice A lock with this id exists (or existed).
    error Duplicate();
    /// @notice `msg.value` is not the amount (ETH) or not zero (a token).
    error BadValue();
    /// @notice The token moved another amount than asked (fee-on-transfer, rebasing).
    error FeeOnTransfer();
    /// @notice No open lock has these fields.
    error NotLocked();
    /// @notice `sha256(preimage)` is not the hash lock.
    error BadPreimage();
    /// @notice The timelock has not been reached.
    error TooEarly();
    /// @notice Only the recipient may release a lock.
    error NotRecipient();
    /// @notice Nothing is owed.
    error NothingOwed();
    /// @notice The caller left the push too little gas to tell a refusing recipient from a
    /// starved one.
    error InsufficientGas();
    /// @notice An ETH withdrawal was refused.
    error TransferFailed();

    /// @param tokens Allowed tokens, `address(0)` for ETH; one to three, distinct.
    /// @param maxPerLock The largest single lock of each token (above zero).
    /// @param maxTotal The most of each token open locks may hold at once (at least `maxPerLock`).
    constructor(address[] memory tokens, uint256[] memory maxPerLock, uint256[] memory maxTotal) {
        uint256 n = tokens.length;
        if (n == 0 || n > 3 || maxPerLock.length != n || maxTotal.length != n) revert BadConfig();
        for (uint256 i; i < n; ++i) {
            if (maxPerLock[i] == 0 || maxPerLock[i] > maxTotal[i]) revert BadConfig();
            if (tokens[i] != ETH && tokens[i].code.length == 0) revert BadConfig();
            for (uint256 j; j < i; ++j) {
                if (tokens[j] == tokens[i]) revert BadConfig();
            }
        }
        COUNT = n;
        TOKEN_0 = tokens[0];
        PER_LOCK_0 = maxPerLock[0];
        TOTAL_0 = maxTotal[0];
        TOKEN_1 = n > 1 ? tokens[1] : ETH;
        PER_LOCK_1 = n > 1 ? maxPerLock[1] : 0;
        TOTAL_1 = n > 1 ? maxTotal[1] : 0;
        TOKEN_2 = n > 2 ? tokens[2] : ETH;
        PER_LOCK_2 = n > 2 ? maxPerLock[2] : 0;
        TOTAL_2 = n > 2 ? maxTotal[2] : 0;
    }

    /// @notice Whether `token` is allowed, and its caps.
    function caps(address token) public view returns (bool allowed, uint256 maxPerLock, uint256 maxTotal) {
        if (token == TOKEN_0) return (true, PER_LOCK_0, TOTAL_0);
        if (COUNT > 1 && token == TOKEN_1) return (true, PER_LOCK_1, TOTAL_1);
        if (COUNT > 2 && token == TOKEN_2) return (true, PER_LOCK_2, TOTAL_2);
        return (false, 0, 0);
    }

    /// @notice The id of a lock: `keccak256(abi.encode(block.chainid, address(this), token,
    /// amount, recipient, refundTo, hashlock, timelock, memoHash))`, `memoHash = keccak256(memo)`.
    function lockId(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes32 memoHash
    ) public view returns (bytes32) {
        return keccak256(
            abi.encode(block.chainid, address(this), token, amount, recipient, refundTo, hashlock, timelock, memoHash)
        );
    }

    /// @notice Lock `amount` of `token` (ETH: send it as `msg.value`; a token: approve exactly
    /// `amount` first) for `recipient` under `hashlock = sha256(preimage)`, returnable to
    /// `refundTo` from `timelock` (a Unix time, this chain's block timestamps).
    /// @param memo Up to 128 bytes stored only in the `Locked` event (the swap memo).
    /// @return id The lock's id.
    function lock(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes calldata memo
    ) external payable nonReentrant returns (bytes32 id) {
        _checkLock(token, amount, recipient, refundTo, timelock, memo.length);
        id = lockId(token, amount, recipient, refundTo, hashlock, timelock, keccak256(memo));
        if (status[id] != Status.None) revert Duplicate();

        status[id] = Status.Locked;
        locked[token] += amount;
        emit Locked(id, hashlock, recipient, token, amount, refundTo, timelock, memo);

        if (token != ETH) _pull(token, amount);
    }

    /// @notice Pay a lock to its recipient with the preimage of its hash lock. Anyone may call,
    /// at any time until the lock is refunded.
    function claim(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes32 memoHash,
        bytes32 preimage
    ) external nonReentrant {
        bytes32 id = _open(token, amount, recipient, refundTo, hashlock, timelock, memoHash);
        if (sha256(abi.encodePacked(preimage)) != hashlock) revert BadPreimage();

        status[id] = Status.Claimed;
        locked[token] -= amount;
        emit Claimed(id, preimage);

        _push(token, recipient, amount);
    }

    /// @notice Return a lock to its `refundTo` once `block.timestamp >= timelock`. Anyone may call.
    function refund(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes32 memoHash
    ) external nonReentrant {
        bytes32 id = _open(token, amount, recipient, refundTo, hashlock, timelock, memoHash);
        if (block.timestamp < timelock) revert TooEarly();

        status[id] = Status.Refunded;
        locked[token] -= amount;
        emit Refunded(id);

        _push(token, refundTo, amount);
    }

    /// @notice The recipient returns a lock to its `refundTo` early (it gives up the claim).
    function release(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes32 memoHash
    ) external nonReentrant {
        bytes32 id = _open(token, amount, recipient, refundTo, hashlock, timelock, memoHash);
        if (msg.sender != recipient) revert NotRecipient();

        status[id] = Status.Refunded;
        locked[token] -= amount;
        emit Released(id);

        _push(token, refundTo, amount);
    }

    /// @notice Withdraw everything of `token` owed to the caller, to `to` (any address: a
    /// blacklisted or refusing owner sends it elsewhere).
    function withdraw(address token, address to) external nonReentrant {
        if (to == address(0)) revert ZeroAddress();
        uint256 amount = owed[msg.sender][token];
        if (amount == 0) revert NothingOwed();

        owed[msg.sender][token] = 0;
        emit Withdrawn(msg.sender, token, to, amount);

        if (token == ETH) {
            bool ok;
            assembly ("memory-safe") {
                ok := call(gas(), to, amount, 0, 0, 0, 0)
            }
            if (!ok) revert TransferFailed();
        } else {
            IERC20(token).safeTransfer(to, amount);
        }
    }

    /// @dev Every check `lock` makes before it changes anything.
    function _checkLock(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        uint256 timelock,
        uint256 memoLength
    ) private view {
        (bool allowed, uint256 maxPerLock, uint256 maxTotal) = caps(token);
        if (!allowed) revert NotAllowed();
        if (amount == 0) revert ZeroAmount();
        if (recipient == address(0) || refundTo == address(0)) revert ZeroAddress();
        if (memoLength > MAX_MEMO) revert MemoTooLong();
        if (timelock < block.timestamp + MIN_TIMELOCK || timelock > block.timestamp + MAX_TIMELOCK) {
            revert TimelockOutOfRange();
        }
        if (amount > maxPerLock || locked[token] + amount > maxTotal) revert CapExceeded();
        if (token == ETH ? msg.value != amount : msg.value != 0) revert BadValue();
    }

    /// @dev Take exactly `amount` of `token` from the caller (approved beforehand).
    function _pull(address token, uint256 amount) private {
        uint256 before = IERC20(token).balanceOf(address(this));
        IERC20(token).safeTransferFrom(msg.sender, address(this), amount);
        if (IERC20(token).balanceOf(address(this)) != before + amount) revert FeeOnTransfer();
    }

    /// @dev The id of the lock with these fields, which must be open.
    function _open(
        address token,
        uint256 amount,
        address recipient,
        address refundTo,
        bytes32 hashlock,
        uint256 timelock,
        bytes32 memoHash
    ) private view returns (bytes32 id) {
        id = lockId(token, amount, recipient, refundTo, hashlock, timelock, memoHash);
        if (status[id] != Status.Locked) revert NotLocked();
    }

    /// @dev Pay `amount` of `token` to `to` with a gas cap; on failure credit `owed`. No return
    /// data is copied from an ETH recipient and at most 32 bytes from a token.
    function _push(address token, address to, uint256 amount) private {
        uint256 cap;
        bool ok;
        if (token == ETH) {
            cap = ETH_PUSH_GAS;
            assembly ("memory-safe") {
                ok := call(ETH_PUSH_GAS, to, amount, 0, 0, 0, 0)
            }
        } else {
            cap = TOKEN_PUSH_GAS;
            bytes memory data = abi.encodeCall(IERC20.transfer, (to, amount));
            uint256 size;
            uint256 word;
            assembly ("memory-safe") {
                ok := call(TOKEN_PUSH_GAS, token, 0, add(data, 0x20), mload(data), 0, 0x20)
                size := returndatasize()
                word := mload(0)
            }
            // As SafeERC20: no return data from a contract, or a first word of exactly 1.
            ok = ok && (size == 0 ? token.code.length > 0 : size >= 32 && word == 1);
        }
        if (!ok) {
            // A call that got less than `cap` (the caller sent too little gas: EIP-150 passes on
            // at most 63/64) leaves under cap/63 behind. Refuse rather than credit, so no one can
            // push a recipient into withdrawing by starving the payment.
            if (gasleft() < cap / 63) revert InsufficientGas();
            owed[to][token] += amount;
            emit Credited(to, token, amount);
        }
    }
}
