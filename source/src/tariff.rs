//! Electricity prices: one flat price, or Vietnam's progressive household tiers.
use serde::{Deserialize, Serialize};

/// EVN household prices from 1 Nov 2026 (Decision 2892/QD-BCT), VND per kWh before VAT.
const EVN: [(Option<u32>, u32); 5] =
    [(Some(100), 1901), (Some(200), 2289), (Some(400), 2894), (Some(700), 3456), (None, 3844)];

#[derive(Serialize, Deserialize, Clone)]
pub struct Tariff { pub tiered: bool, pub price: Option<u32>, pub other: f64, pub vat: f64, pub prices: Vec<u32> }

#[derive(Serialize)]
pub struct TierUse { from: u32, to: Option<u32>, price: u32, default_price: u32, kwh: f64, cost: f64 }

impl Tariff {
    pub fn new(price: Option<u32>) -> Tariff {
        Tariff { tiered: price.is_none(), price, other: 0.0, vat: 8.0, prices: EVN.map(|t| t.1).to_vec() }
    }
    pub fn check(&self) -> Result<(), String> {
        let ok = |p: &u32| (1..=100_000).contains(p);
        if !self.price.iter().chain(&self.prices).all(ok) || self.prices.len() != EVN.len() {
            return Err("Each price must be between 1 and 100,000 ₫.".into());
        }
        if !(0.0..=100_000.0).contains(&self.other) { return Err("Other use must be between 0 and 100,000 kWh.".into()); }
        if !(0.0..=100.0).contains(&self.vat) { return Err("VAT must be between 0 and 100%.".into()); }
        Ok(())
    }
    /// Tiers count the whole home, so the unit's use sits on top of everything else.
    pub fn tiers(&self, month_kwh: f64) -> Vec<TierUse> {
        let (mut low, start, end) = (0, self.other, self.other + month_kwh);
        EVN.iter().zip(&self.prices).map(|(&(to, default_price), &price)| {
            let high = to.map_or(f64::INFINITY, f64::from);
            let kwh = (end.min(high) - start.max(low as f64)).max(0.0);
            let from = if low == 0 { 0 } else { low + 1 };
            low = to.unwrap_or(low);
            TierUse { from, to, price, default_price, kwh, cost: kwh * price as f64 }
        }).collect()
    }
    /// What the unit adds to a month's bill. `None` when no flat price is set.
    pub fn month_cost(&self, month_kwh: f64) -> Option<f64> {
        if !self.tiered { return self.price.map(|p| p as f64 * month_kwh); }
        Some(self.tiers(month_kwh).iter().map(|t| t.cost).sum::<f64>() * (1.0 + self.vat / 100.0))
    }
    /// Cost of part of a month, at that month's average price, so days add up to the month.
    pub fn part_cost(&self, kwh: f64, month_kwh: f64) -> Option<f64> {
        if month_kwh <= 0.0 { return self.month_cost(0.0); }
        Some(self.month_cost(month_kwh)? * kwh / month_kwh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(other: f64) -> Tariff { Tariff { other, vat: 0.0, ..Tariff::new(None) } }
    #[test]
    fn matches_published_example() {
        // EVN's example: 300 kWh = 190,100 + 228,900 + 289,400 before VAT
        assert_eq!(t(0.0).month_cost(300.0), Some(708_400.0));
        let vat = Tariff { vat: 8.0, ..t(0.0) }.month_cost(300.0).unwrap();
        assert!((vat - 765_072.0).abs() < 1e-6);
    }
    #[test]
    fn unit_pays_the_top_tiers() {
        // 150 used elsewhere, 100 by the unit: 50 in tier 2 and 50 in tier 3
        let c = t(150.0);
        assert_eq!(c.tiers(100.0).iter().map(|t| t.kwh).collect::<Vec<_>>(), [0.0, 50.0, 50.0, 0.0, 0.0]);
        assert_eq!(c.month_cost(100.0), Some(50.0 * 2289.0 + 50.0 * 2894.0));
        assert_eq!(c.month_cost(100.0).unwrap(), t(0.0).month_cost(250.0).unwrap() - t(0.0).month_cost(150.0).unwrap());
        assert_eq!(t(800.0).month_cost(10.0), Some(38_440.0));
    }
    #[test]
    fn days_add_up_and_flat_price_works() {
        let c = t(150.0);
        let sum = c.part_cost(30.0, 100.0).unwrap() + c.part_cost(70.0, 100.0).unwrap();
        assert!((sum - c.month_cost(100.0).unwrap()).abs() < 1e-6);
        assert_eq!(c.part_cost(0.0, 0.0), Some(0.0));
        let flat = Tariff::new(Some(3000));
        assert_eq!((flat.tiered, flat.month_cost(2.0)), (false, Some(6000.0)));
        assert_eq!(Tariff { price: None, tiered: false, ..flat }.month_cost(2.0), None);
    }
    #[test]
    fn rejects_bad_values() {
        assert!(Tariff::new(None).check().is_ok());
        for bad in [Tariff { price: Some(0), ..t(0.0) }, Tariff { prices: vec![1], ..t(0.0) }, t(-1.0), t(f64::NAN),
            Tariff { vat: 101.0, ..t(0.0) }] { assert!(bad.check().is_err()); }
    }
}
