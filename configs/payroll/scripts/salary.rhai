// Salary posting: the same formulas as src/payroll.rs (Rhai cannot
// call Rust directly — keep the two in sync).
//
//   gross = sum of the lines (base + bonus + overtime, already
//           computed from the timesheet: monthly salary pro-rated by
//           worked days, or hourly rate x hours)
//   PIT   = gross * 12%    (personal income tax, flat — Tax Code)
//   INPS  = gross * 0.1%   (individual pension contributions withheld)
//   net   = gross - PIT - INPS  (what the employee is owed)
//   social tax (employer) = gross * 12%  (unified social payment)
//
// Ledger entries (all exact Decimals; post_entry rounds to 2 places):
//   Dr 2010 / Cr 6710  gross        (payroll expense / salaries payable)
//   Dr 6710 / Cr 6410  PIT          (income tax payable)
//   Dr 6710 / Cr 6510  INPS         (pension payable)
//   Dr 2010 / Cr 6510  social tax   (employer social tax)
// The 6710 balance after posting is exactly the net pay.
// Verify the rates against the current Tax Code before production
// use — see src/payroll.rs. Returns no movements (no stock here).
let gross = dec(0);
for item in doc.items {
    if item.amount != () {
        gross = gross + dec(item.amount);
    }
}
if gross > 0 {
    let pit = gross * dec(0.12);
    let inps = gross * dec(0.001);
    let social = gross * dec(0.12);
    post_entry("2010", "6710", gross, `Salary ${doc.id} (${doc.month})`);
    post_entry("6710", "6410", pit, `PIT 12% — salary ${doc.id}`);
    post_entry("6710", "6510", inps, `INPS 0.1% — salary ${doc.id}`);
    post_entry("2010", "6510", social, `Social tax 12% — salary ${doc.id}`);
}
[]
