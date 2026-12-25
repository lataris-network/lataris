//! Keeps the operators' addresses in gas (`ltr_swap::eth::engine::gas`, docs/MAKER.md): what the
//! Ethereum stepper does after the swaps, and what `ltr-maker eth-gas` shows.

use std::collections::BTreeSet;
use std::sync::Arc;

use ltr_swap::eth::Asset;
use ltr_swap::eth::engine::EvmEngine;
use ltr_swap::eth::engine::gas::{GasBook, GasLine, GasPlan, in_flight};
use ltr_swap::eth::keys::to_checksum;
use ltr_swap::eth::record::EvmSwapRecord;
use ltr_swap::{Result, SwapError};

use crate::risk::evm_promised;

/// What keeping the addresses in gas needs.
#[derive(Clone)]
pub struct Gas {
    /// How much lies at each address.
    pub plan: GasPlan,
    /// The transfers.
    pub book: Arc<dyn GasBook>,
    /// Wei that stay at the inventory address (`evm_risk.eth_gas_reserve`).
    pub reserve: u128,
}

/// `wei` as ETH, for a log line.
pub fn eth(wei: u128) -> String {
    let (whole, rest) = (
        wei / 1_000_000_000_000_000_000,
        wei % 1_000_000_000_000_000_000,
    );
    format!("{whole}.{:06}", rest / 1_000_000_000_000)
}

impl Gas {
    /// For each operator: follow the transfers to its address, or send the next one that is due. And say so
    /// while the addresses hold too little for a new swap. What one operator does or answers holds up
    /// no transfer for another.
    pub fn step(&self, evm: &EvmEngine) -> Result<()> {
        let records = evm.store().list()?;
        evm.gas_round(|| {
            for (source, operator) in evm.eth().operators().enumerate() {
                if let Err(e) = self.fill(evm, source, &records) {
                    tracing::warn!(%operator, error = %e, "gas for claims and refunds");
                }
            }
            let lines = evm.gas_lines()?;
            if !self.plan.enough(&lines, &records) {
                for l in &lines {
                    tracing::warn!(
                        operator = %l.operator,
                        address = %to_checksum(&l.address),
                        eth = %eth(l.least),
                        per_swap = %eth(self.plan.per_swap),
                        "no quotes for Ethereum pairs until the gas for claims and refunds is there"
                    );
                }
            }
            Ok(())
        })
    }

    /// The gas at the address of the operator at `source`.
    fn fill(&self, evm: &EvmEngine, source: usize, records: &[EvmSwapRecord]) -> Result<()> {
        let book = &*self.book;
        let Some(view) = evm.follow_gas(book, source)? else {
            return Ok(());
        };
        let kept = evm_promised(records, Asset::Eth).saturating_add(self.reserve);
        let Some(t) = evm.gas_due(book, &self.plan, records, kept, &view)? else {
            return Ok(());
        };
        // Stored before it is sent.
        book.put_top_up(&t)?;
        tracing::info!(
            operator = %t.operator,
            address = %to_checksum(&t.address),
            eth = %eth(t.wei),
            "gas for claims and refunds"
        );
        evm.send_gas(&t)
    }

    /// Refuse a new swap beside `records` whose claim or refund would have to wait for gas.
    pub fn check(&self, lines: &[GasLine], records: &[EvmSwapRecord]) -> Result<()> {
        if self.plan.enough(lines, records) {
            return Ok(());
        }
        Err(SwapError::Refused(
            "the maker's gas for claims and refunds is too low just now: try again later".into(),
        ))
    }

    /// What is promised of the inventory's ETH besides the locks: transfers not yet taken from it.
    pub fn promised(&self, now: u64) -> Result<u128> {
        Ok(in_flight(&self.book.top_ups()?, now))
    }

    /// The operators whose addresses may hold gas: those configured, and those of earlier transfers.
    pub fn operators(&self, evm: &EvmEngine) -> Result<BTreeSet<String>> {
        let mut all: BTreeSet<String> = evm.eth().operators().map(str::to_owned).collect();
        all.extend(self.book.top_ups()?.into_iter().map(|t| t.operator));
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wei_read_as_eth() {
        assert_eq!(eth(36_000_000_000_000_000), "0.036000");
        assert_eq!(eth(12_000_000_000_000_000_000), "12.000000");
        assert_eq!(eth(0), "0.000000");
    }
}
