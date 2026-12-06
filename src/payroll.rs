//! Payroll calculations (v1.0, block 3) — pure functions, no HTTP, no DB.
//!
//! All money is exact [`Decimal`]; nothing here touches f64. The
//! `configs/payroll` pack's Rhai scripts implement the same formulas
//! (Rhai cannot call Rust directly) — keep the two in sync; the pack
//! README says so too.
//!
//! # Statutory rates (Uzbekistan — CITE AND CAVEAT)
//!
//! The rates below are the ones in force as commonly published for
//! Uzbekistan; **verify them against the current Tax Code and Labour
//! Code before production use** — rates change, and this module is
//! not legal advice.
//!
//! * Personal income tax (PIT, `daromad solig'i`): **12% flat** on
//!   gross salary (Tax Code, flat 12% rate since 1 January 2019).
//! * INPS — individual accumulative pension contributions
//!   (`jamg'arib boriladigan pensiya badallari`): **0.1%** of gross
//!   salary, withheld from the employee and credited to their
//!   individual pension account.
//! * Social tax / unified social payment (employer, `yagona ijtimoiy
//!   to'lov`): **12%** of the payroll fund for most legal entities.
//!   Budget-funded organisations pay a higher rate (25%) — this
//!   module uses the 12% commercial rate; pass a different rate via
//!   [`SalaryRates`] when that does not apply.
//! * Annual paid leave (Labour Code, in force 30 April 2023):
//!   minimum **21 calendar days** per year. The accrual rate used
//!   here is **2.3 days per month** (27.6 days/year) — that is the
//!   pack's policy rate, deliberately above the 21-day statutory
//!   floor; the floor alone would accrue at 21/12 = 1.75 days/month.
//!   [`VACATION_ACCRUAL_DAYS_PER_MONTH`] is the policy rate;
//!   [`ANNUAL_LEAVE_MIN_DAYS`] is the legal floor.

#![allow(dead_code)]
//! The functions above are a library-style pure module for the
//! payroll config pack and its tests; no handler calls them yet, so
//! without this the binary build would warn about dead code.

use rust_decimal::Decimal;

/// Personal income tax: 12% flat on gross salary.
pub const PIT_RATE: Decimal = Decimal::from_parts(12, 0, 0, false, 2); // 0.12
/// INPS (individual pension contributions): 0.1% withheld from the employee.
pub const INPS_RATE: Decimal = Decimal::from_parts(1, 0, 0, false, 3); // 0.001
/// Employer social tax (unified social payment): 12% of gross salary.
pub const SOCIAL_TAX_RATE: Decimal = Decimal::from_parts(12, 0, 0, false, 2); // 0.12
/// Statutory minimum annual paid leave, calendar days (Labour Code).
pub const ANNUAL_LEAVE_MIN_DAYS: Decimal = Decimal::from_parts(21, 0, 0, false, 0);
/// Vacation accrual policy rate: days of leave earned per month worked.
/// 2.3 x 12 = 27.6 days/year, above the 21-day legal floor (see header).
pub const VACATION_ACCRUAL_DAYS_PER_MONTH: Decimal =
    Decimal::from_parts(23, 0, 0, false, 1); // 2.3

/// The rates a salary run uses. Defaults are the commercial-entity
/// statutory rates above; override `social_tax_rate` for budget
/// organisations (25%) or whenever the law changes.
#[derive(Debug, Clone, Copy)]
pub struct SalaryRates {
    /// Personal income tax rate (default 12%).
    pub pit_rate: Decimal,
    /// INPS withholding rate (default 0.1%).
    pub inps_rate: Decimal,
    /// Employer social tax rate (default 12%).
    pub social_tax_rate: Decimal,
}

impl Default for SalaryRates {
    fn default() -> Self {
        Self {
            pit_rate: PIT_RATE,
            inps_rate: INPS_RATE,
            social_tax_rate: SOCIAL_TAX_RATE,
        }
    }
}

/// The result of one salary calculation: gross, every deduction, net,
/// and what the employer pays on top.
#[derive(Debug, Clone, PartialEq)]
pub struct SalaryBreakdown {
    /// Gross pay before deductions.
    pub gross: Decimal,
    /// Personal income tax withheld (12% of gross).
    pub pit: Decimal,
    /// INPS pension contribution withheld (0.1% of gross).
    pub inps: Decimal,
    /// Net pay to the employee: gross - pit - inps.
    pub net: Decimal,
    /// Employer social tax (12% of gross) — not deducted from the
    /// employee, paid by the employer on top.
    pub social_tax_employer: Decimal,
    /// Total employer cost: gross + social tax.
    pub total_employer_cost: Decimal,
}

fn round_money(v: Decimal) -> Decimal {
    v.round_dp(2)
}

/// Apply PIT + INPS deductions and the employer social tax to a gross
/// amount. All money is rounded to 2 places (tiyin).
pub fn apply_deductions(gross: Decimal, rates: SalaryRates) -> SalaryBreakdown {
    let gross = round_money(gross);
    let pit = round_money(gross * rates.pit_rate);
    let inps = round_money(gross * rates.inps_rate);
    let net = round_money(gross - pit - inps);
    let social_tax_employer = round_money(gross * rates.social_tax_rate);
    let total_employer_cost = round_money(gross + social_tax_employer);
    SalaryBreakdown {
        gross,
        pit,
        inps,
        net,
        social_tax_employer,
        total_employer_cost,
    }
}

/// Monthly salary, pro-rated by worked days:
///
/// `gross = monthly_salary * worked_days / scheduled_working_days`.
///
/// A full month (worked == scheduled) pays the full salary; an
/// employee who worked 11 of 22 days gets exactly half. Errors on
/// nonsense input (zero scheduled days, worked > scheduled, any
/// negative value) instead of inventing a number.
pub fn monthly_salary(
    monthly_salary: Decimal,
    scheduled_working_days: u32,
    worked_days: u32,
    rates: SalaryRates,
) -> Result<SalaryBreakdown, String> {
    if scheduled_working_days == 0 {
        return Err("scheduled_working_days must be > 0".to_string());
    }
    if worked_days > scheduled_working_days {
        return Err(format!(
            "worked_days ({}) cannot exceed scheduled_working_days ({})",
            worked_days, scheduled_working_days
        ));
    }
    if monthly_salary < Decimal::ZERO {
        return Err("monthly_salary must not be negative".to_string());
    }
    let gross = monthly_salary * Decimal::from(worked_days) / Decimal::from(scheduled_working_days);
    Ok(apply_deductions(gross, rates))
}

/// Hourly salary: `gross = hourly_rate * hours_worked`.
pub fn hourly_salary(
    hourly_rate: Decimal,
    hours_worked: Decimal,
    rates: SalaryRates,
) -> Result<SalaryBreakdown, String> {
    if hourly_rate < Decimal::ZERO {
        return Err("hourly_rate must not be negative".to_string());
    }
    if hours_worked < Decimal::ZERO {
        return Err("hours_worked must not be negative".to_string());
    }
    Ok(apply_deductions(hourly_rate * hours_worked, rates))
}

/// Vacation days accrued for `months_worked` months at the policy
/// rate of 2.3 days/month. A full year accrues 27.6 days — above the
/// 21-day statutory minimum ([`ANNUAL_LEAVE_MIN_DAYS`]).
pub fn vacation_accrual_days(months_worked: Decimal) -> Decimal {
    (months_worked * VACATION_ACCRUAL_DAYS_PER_MONTH).round_dp(1)
}

/// Remaining vacation balance: accrued days minus days already taken.
/// Never goes below zero in the returned value — taking more than
/// accrued is a negative balance in the register, not here; callers
/// that need the raw difference should subtract directly.
pub fn vacation_balance(accrued_days: Decimal, used_days: Decimal) -> Decimal {
    let balance = accrued_days - used_days;
    if balance < Decimal::ZERO {
        Decimal::ZERO
    } else {
        balance.round_dp(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn default_rates() -> SalaryRates {
        SalaryRates::default()
    }

    #[test]
    fn full_month_salary() {
        // 5,000,000 UZS, 22/22 days: PIT 600,000; INPS 5,000;
        // net 4,395,000; employer social tax 600,000; cost 5,600,000.
        let b = monthly_salary(dec("5000000"), 22, 22, default_rates()).unwrap();
        assert_eq!(b.gross, dec("5000000"));
        assert_eq!(b.pit, dec("600000"));
        assert_eq!(b.inps, dec("5000"));
        assert_eq!(b.net, dec("4395000"));
        assert_eq!(b.social_tax_employer, dec("600000"));
        assert_eq!(b.total_employer_cost, dec("5600000"));
    }

    #[test]
    fn half_month_pro_rata_is_exact() {
        // 11 of 22 days = exactly half: gross 2,500,000.
        let b = monthly_salary(dec("5000000"), 22, 11, default_rates()).unwrap();
        assert_eq!(b.gross, dec("2500000"));
        assert_eq!(b.pit, dec("300000"));
        assert_eq!(b.inps, dec("2500"));
        assert_eq!(b.net, dec("2197500"));
    }

    #[test]
    fn hourly_salary_calc() {
        // 50,000/hour x 160 h = 8,000,000 gross.
        let b = hourly_salary(dec("50000"), dec("160"), default_rates()).unwrap();
        assert_eq!(b.gross, dec("8000000"));
        assert_eq!(b.pit, dec("960000"));
        assert_eq!(b.inps, dec("8000"));
        assert_eq!(b.net, dec("7032000"));
        assert_eq!(b.total_employer_cost, dec("8960000"));
    }

    #[test]
    fn deductions_round_to_tiyin() {
        // Gross 999,999: INPS 999.999 -> 1,000.00; PIT 119,999.88.
        let b = apply_deductions(dec("999999"), default_rates());
        assert_eq!(b.inps, dec("1000"));
        assert_eq!(b.pit, dec("119999.88"));
        assert_eq!(b.net, dec("878999.12"));
    }

    #[test]
    fn invalid_inputs_are_errors_not_numbers() {
        assert!(monthly_salary(dec("5000000"), 0, 0, default_rates()).is_err());
        assert!(monthly_salary(dec("5000000"), 22, 23, default_rates()).is_err());
        assert!(monthly_salary(dec("-1"), 22, 22, default_rates()).is_err());
        assert!(hourly_salary(dec("50000"), dec("-1"), default_rates()).is_err());
    }

    #[test]
    fn vacation_accrual_and_balance() {
        // 12 months -> 27.6 days (above the 21-day legal floor);
        // 6 months -> 13.8 days.
        assert_eq!(vacation_accrual_days(dec("12")), dec("27.6"));
        assert_eq!(vacation_accrual_days(dec("6")), dec("13.8"));
        assert_eq!(vacation_accrual_days(dec("1")), dec("2.3"));
        assert_eq!(vacation_balance(dec("27.6"), dec("14")), dec("13.6"));
        // Used more than accrued clamps at zero.
        assert_eq!(vacation_balance(dec("5"), dec("10")), dec("0"));
    }

    #[test]
    fn statutory_floor_is_21_days() {
        assert_eq!(ANNUAL_LEAVE_MIN_DAYS, dec("21"));
        // The policy accrual for a full year exceeds the floor.
        assert!(vacation_accrual_days(dec("12")) > ANNUAL_LEAVE_MIN_DAYS);
    }
}
