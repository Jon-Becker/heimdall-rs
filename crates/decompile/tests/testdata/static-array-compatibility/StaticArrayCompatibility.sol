// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

contract StaticArrayCompatibility {
    function f(uint256[2] calldata values) external pure returns (uint256) {
        return values[0];
    }

    function firstAddress(address[2] calldata values) external pure returns (address) {
        return values[0];
    }

    function bothWords(uint256[2] calldata values) external pure returns (uint256) {
        return values[0] ^ values[1];
    }

    function followingScalar(uint256[2] calldata values, uint256 marker)
        external pure returns (uint256)
    {
        return values[0] ^ marker;
    }

    function leadingScalar(uint256 marker, uint256[2] calldata values)
        external pure returns (uint256)
    {
        return marker ^ values[1];
    }

    function lastNested(uint256[2][2] calldata values) external pure returns (uint256) {
        return values[1][1];
    }

    function bytesLength(bytes calldata value) external pure returns (uint256) {
        return value.length;
    }

    function arrayLength(uint256[] calldata values) external pure returns (uint256) {
        return values.length;
    }
}
