// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

/// @notice Refuses every ETH payment.
contract Reverter {
    receive() external payable {
        revert("no thanks");
    }
}

/// @notice Burns all the gas it is given when paid.
contract GasBurner {
    receive() external payable {
        uint256 i;
        while (true) {
            i++;
        }
    }
}

/// @notice Needs about 45,000 gas to accept a payment (two fresh storage writes): enough within
/// SwapLock's 50,000 push gas, not enough if a caller starves the push.
contract GasHungry {
    uint256 public a;
    uint256 public b;

    receive() external payable {
        a = gasleft();
        b = gasleft();
    }
}

/// @notice Tries to call back into SwapLock while being paid.
contract ReentrantRecipient {
    address public target;
    bytes public data;
    bool public reentered;

    function arm(address target_, bytes calldata data_) external {
        target = target_;
        data = data_;
    }

    receive() external payable {
        if (target != address(0)) {
            (bool ok,) = target.call(data);
            reentered = ok;
            require(ok, "reentry refused");
        }
    }
}
