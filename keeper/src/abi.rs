//! The slices of the StockGuard and MockFeed ABIs the off-chain code calls.
//! Enums travel as uint8, matching `IStockGuard.Session` and `IStockGuard.Tradability`.

alloy::sol! {
    #[sol(rpc)]
    interface IStockGuard {
        struct AssetStatus {
            string symbol;
            uint8 session;
            bool halted;
            bool active;
            uint8 tradability;
            uint64 updatedAt;
        }

        function tokens() external view returns (address[] memory);
        function status(address token) external view returns (AssetStatus memory);
        function check(address token, uint256 quotedPrice, uint256 maxDeviationBps)
            external view returns (uint8 verdict, uint256 reasons);
        function updateStatusBatch(
            address[] tokenList,
            uint8[] sessions,
            bool[] halted,
            bool[] active,
            uint8[] tradability
        ) external;
        function heartbeat() external;
        function feedOf(address token) external view returns (address);
        function isSentinel(address account) external view returns (bool);
        function sentinelState() external view returns (uint256 silent, uint256 recovering);
        function quorum() external view returns (uint8);
        function registerAsset(address token, string symbol, address feed) external;
        function registered(address token) external view returns (bool);
    }

    #[sol(rpc)]
    interface IMockFeed {
        function latestRoundData() external view returns (uint80, int256, uint256, uint256, uint80);
        function set(int256 answer, uint256 updatedAt) external;
    }
}
