// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

contract StaticArrayCompatibility {
    struct Pair {
        uint256 amount;
        address owner;
    }

    struct DynamicPair {
        uint256 amount;
        bytes payload;
    }

    function f(uint256[2] calldata values) external pure returns (uint256) {
        return values[0];
    }

    function firstAddress(address[2] calldata values) external pure returns (address) {
        return values[0];
    }

    function firstBool(bool[2] calldata values) external pure returns (bool) {
        return values[0];
    }

    function firstSigned(int8[2] calldata values) external pure returns (int8) {
        return values[0];
    }

    function cast(int256 value) external pure returns (int8) {
        return int8(value);
    }

    function unalignedWord() external pure returns (uint256 value) {
        assembly {
            value := calldataload(5)
        }
    }

    function firstFunction(function () external[2] calldata values)
        external pure returns (address)
    {
        return values[0].address;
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

    function tupleComponents(Pair calldata value) external pure returns (uint256) {
        return value.amount ^ uint160(value.owner);
    }

    function lastTuple(Pair[2][3] calldata values) external pure returns (address) {
        return values[2][1].owner;
    }

    function dynamicTuple(DynamicPair calldata value) external pure returns (uint256) {
        return value.payload.length;
    }

    function tupleArrayLength(Pair[2][] calldata values) external pure returns (uint256) {
        return values.length;
    }

    function nestedTupleArrayLength(DynamicPair[][] calldata values)
        external pure returns (uint256)
    {
        return values.length;
    }
}
