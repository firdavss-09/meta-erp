// Vacation posting: deduct the vacation days from the employee's
// balance in the vacation_balance information register.
// get_latest reads the pre-posting snapshot; a fresh employee with
// no balance row starts at the full-year entitlement of 27.6 days
// (2.3 days/month x 12 — Labour Code minimum is 21 calendar days,
// see src/payroll.rs). Returns no movements — a vacation moves no stock.
let prev = get_latest("vacation_balance", #{ employee: doc.employee });
let balance = dec(27.6);
if prev != () {
    balance = dec(prev.balance);
}
let days = dec(0);
if doc.days != () {
    days = dec(doc.days);
}
write_info("vacation_balance", #{ employee: doc.employee, balance: balance - days });
[]
