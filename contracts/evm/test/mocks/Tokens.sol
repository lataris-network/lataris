// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

/// @notice A plain ERC-20 with 6 decimals and open minting (stands in for USDC in tests).
contract MockERC20 {
    string public name;
    string public symbol;
    uint8 public immutable decimals;
    uint256 public totalSupply;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    event Transfer(address indexed from, address indexed to, uint256 value);
    event Approval(address indexed owner, address indexed spender, uint256 value);

    constructor(string memory name_, string memory symbol_, uint8 decimals_) {
        name = name_;
        symbol = symbol_;
        decimals = decimals_;
    }

    function mint(address to, uint256 amount) external {
        totalSupply += amount;
        balanceOf[to] += amount;
        emit Transfer(address(0), to, amount);
    }

    function approve(address spender, uint256 amount) public virtual returns (bool) {
        allowance[msg.sender][spender] = amount;
        emit Approval(msg.sender, spender, amount);
        return true;
    }

    function transfer(address to, uint256 amount) public virtual returns (bool) {
        _move(msg.sender, to, amount);
        return true;
    }

    function transferFrom(address from, address to, uint256 amount) public virtual returns (bool) {
        _spend(from, amount);
        _move(from, to, amount);
        return true;
    }

    function _spend(address from, uint256 amount) internal {
        uint256 a = allowance[from][msg.sender];
        require(a >= amount, "allowance");
        if (a != type(uint256).max) allowance[from][msg.sender] = a - amount;
    }

    function _move(address from, address to, uint256 amount) internal virtual {
        require(balanceOf[from] >= amount, "balance");
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
        emit Transfer(from, to, amount);
    }
}

/// @notice USDT's quirks: `transfer`, `transferFrom` and `approve` return nothing, and `approve`
/// from a nonzero allowance to another nonzero allowance reverts.
contract MockUSDT {
    uint8 public constant decimals = 6;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    function mint(address to, uint256 amount) external {
        balanceOf[to] += amount;
    }

    function approve(address spender, uint256 amount) external {
        require(amount == 0 || allowance[msg.sender][spender] == 0, "USDT: approve from nonzero");
        allowance[msg.sender][spender] = amount;
    }

    function transfer(address to, uint256 amount) external {
        require(balanceOf[msg.sender] >= amount, "balance");
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
    }

    function transferFrom(address from, address to, uint256 amount) external {
        require(allowance[from][msg.sender] >= amount, "allowance");
        require(balanceOf[from] >= amount, "balance");
        allowance[from][msg.sender] -= amount;
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
    }
}

/// @notice Keeps 1 % of every transfer: SwapLock must refuse it.
contract MockFeeOnTransfer is MockERC20 {
    constructor() MockERC20("Fee", "FEE", 18) {}

    function _move(address from, address to, uint256 amount) internal override {
        uint256 fee = amount / 100;
        require(balanceOf[from] >= amount, "balance");
        balanceOf[from] -= amount;
        balanceOf[to] += amount - fee;
        totalSupply -= fee;
        emit Transfer(from, to, amount - fee);
    }
}

/// @notice An issuer that can block any address, as USDC and USDT can.
contract MockBlacklist is MockERC20 {
    mapping(address => bool) public blocked;

    constructor() MockERC20("Blocking USD", "BUSD", 6) {}

    function setBlocked(address who, bool b) external {
        blocked[who] = b;
    }

    function _move(address from, address to, uint256 amount) internal override {
        require(!blocked[from] && !blocked[to], "blacklisted");
        super._move(from, to, amount);
    }
}

/// @notice `transfer` returns `false` instead of reverting.
contract MockFalseReturn is MockERC20 {
    bool public fail;

    constructor() MockERC20("False", "FLS", 6) {}

    function setFail(bool f) external {
        fail = f;
    }

    function transfer(address to, uint256 amount) public override returns (bool) {
        if (fail) return false;
        return super.transfer(to, amount);
    }
}

/// @notice `transfer` succeeds and then returns a very large payload.
contract MockReturnBomb is MockERC20 {
    constructor() MockERC20("Bomb", "BMB", 6) {}

    function transfer(address to, uint256 amount) public override returns (bool) {
        _move(msg.sender, to, amount);
        assembly {
            mstore(0, 1)
            return(0, 20000)
        }
    }
}

/// @notice `transfer` burns every unit of gas it is given (an issuer upgrade gone wrong).
contract MockGasBurningToken is MockERC20 {
    bool public burn;

    constructor() MockERC20("Burn", "BRN", 6) {}

    function setBurn(bool b) external {
        burn = b;
    }

    function transfer(address to, uint256 amount) public override returns (bool) {
        if (burn) {
            uint256 i;
            while (true) {
                i++;
            }
        }
        return super.transfer(to, amount);
    }
}
