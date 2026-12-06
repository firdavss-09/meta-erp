# Payroll

Employees, departments, timesheets, salaries and vacations — ready
to run, no code changes needed. The numbers come from the engine's
payroll module (`src/payroll.rs`): monthly salary pro-rated by worked
days, or hourly rate x hours; deductions PIT 12% flat + INPS 0.1%
withheld; employer social tax 12% on top. The salary script
(`scripts/salary.rhai`) implements the same formulas in Rhai.

## Run

```bash
DATABASE_URL=sqlite:payroll.db PORT=3032 ./meta-erp configs/payroll/schema.yaml
# open http://localhost:3032
```

Boots empty — `--seed` only knows the shop schema, so create records
with the API as below.

## What's in it

- **Catalogs:** departments, employees (name, department, position,
  salary_type monthly/hourly, base_rate, hire_date).
- **Documents:** timesheet (one line per day: work_date, hours,
  day_type worked/vacation/sick/absent — record only), salary (lines:
  base/bonus/overtime amounts; posting books gross Dr 2010 / Cr 6710,
  PIT Dr 6710 / Cr 6410, INPS Dr 6710 / Cr 6510, social tax Dr 2010 /
  Cr 6510 — the 6710 balance is exactly the net pay), vacation
  (deducts its days from the vacation_balance register).
- **Registers:** general_ledger (trial balance at
  `GET /api/reports/trial-balance`), vacation_balance (information —
  `GET /api/registers/vacation_balance/latest?employee=<id>`).
- **Reports:** salary_by_earning (totals by base/bonus/overtime).

## Example flow — 5,000,000 UZS salary for December

```bash
# 1. Department + employee (monthly, 5,000,000)
curl -s -X POST localhost:3032/api/departments -H 'Content-Type: application/json' \
  -d '{"name":"Sales"}'
curl -s -X POST localhost:3032/api/employees -H 'Content-Type: application/json' \
  -d '{"name":"Ali Valiyev","department":"<DEPT_ID>","position":"Manager","salary_type":"monthly","base_rate":5000000,"hire_date":"2025-01-15"}'

# 2. Timesheet for December, then post (record only)
curl -s -X POST localhost:3032/api/timesheet -H 'Content-Type: application/json' \
  -d '{"employee":"<EMP_ID>","month":"2026-12","lines":[{"work_date":"2026-12-01","hours":8,"day_type":"worked"}]}'
curl -s -X POST localhost:3032/api/documents/timesheet/<DOC_ID>/post

# 3. Salary 5,000,000, then post — PIT 600,000, INPS 5,000, net 4,395,000
curl -s -X POST localhost:3032/api/salary -H 'Content-Type: application/json' \
  -d '{"employee":"<EMP_ID>","month":"2026-12","lines":[{"earning_type":"base","amount":5000000}]}'
curl -s -X POST localhost:3032/api/documents/salary/<DOC_ID>/post
curl -s localhost:3032/api/reports/trial-balance

# 4. 14 days of vacation — balance falls from 27.6 to 13.6
curl -s -X POST localhost:3032/api/vacation -H 'Content-Type: application/json' \
  -d '{"employee":"<EMP_ID>","start_date":"2026-12-20","end_date":"2027-01-02","days":14}'
curl -s -X POST localhost:3032/api/documents/vacation/<DOC_ID>/post
curl -s 'localhost:3032/api/registers/vacation_balance/latest?employee=<EMP_ID>'
```

**Rates — verify against the current Tax Code and Labour Code before
production use** (see `src/payroll.rs`): PIT 12% flat, INPS 0.1%,
employer social tax 12% (budget organisations pay a higher rate),
annual leave minimum 21 calendar days; the pack accrues 2.3 days/month
(27.6/year, above the 21-day floor).
