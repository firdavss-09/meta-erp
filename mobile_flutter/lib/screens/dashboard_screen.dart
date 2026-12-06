import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../models.dart';
import '../theme.dart';

/// Director dashboard: stock overview, trial-balance totals, the
/// hash-chain integrity badge, and revenue vs COGS vs profit.
class DashboardScreen extends StatefulWidget {
  const DashboardScreen({super.key, required this.api});

  final ApiClient api;

  @override
  State<DashboardScreen> createState() => _DashboardScreenState();
}

class _DashboardData {
  _DashboardData({
    required this.stock,
    required this.products,
    required this.trialBalance,
    required this.cogs,
    required this.integrity,
  });

  final List<StockRow> stock;
  final List<Product> products;
  final TrialBalance trialBalance;
  final CogsReport cogs;
  final IntegrityReport integrity;
}

class _DashboardScreenState extends State<DashboardScreen> {
  Future<_DashboardData>? _future;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  void _refresh() {
    setState(() {
      _future = Future.wait([
        widget.api.stockReport(),
        widget.api.listProducts(),
        widget.api.trialBalance(),
        widget.api.cogsReport(),
        widget.api.verifyIntegrity(),
      ]).then((results) => _DashboardData(
            stock: results[0] as List<StockRow>,
            products: results[1] as List<Product>,
            trialBalance: results[2] as TrialBalance,
            cogs: results[3] as CogsReport,
            integrity: results[4] as IntegrityReport,
          ));
    });
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Director'),
        actions: [
          IconButton(
            icon: const Icon(Icons.refresh_outlined),
            tooltip: 'Refresh',
            onPressed: _refresh,
          ),
        ],
      ),
      body: FutureBuilder<_DashboardData>(
        future: _future,
        builder: (context, snapshot) {
          if (snapshot.connectionState == ConnectionState.waiting) {
            return const Center(child: CircularProgressIndicator());
          }
          if (snapshot.hasError) {
            return _ErrorView(
              error: snapshot.error,
              onRetry: _refresh,
            );
          }
          final data = snapshot.data!;
          return RefreshIndicator(
            onRefresh: () async => _refresh(),
            child: ListView(
              padding: const EdgeInsets.all(16),
              children: [
                _IntegrityCard(integrity: data.integrity),
                const SizedBox(height: 16),
                _SectionTitle('Revenue vs COGS vs profit'),
                const SizedBox(height: 8),
                _ProfitCard(cogs: data.cogs),
                const SizedBox(height: 16),
                _SectionTitle('Stock overview'),
                const SizedBox(height: 8),
                _StockCard(stock: data.stock, products: data.products),
                const SizedBox(height: 16),
                _SectionTitle('Trial balance'),
                const SizedBox(height: 8),
                _TrialBalanceCard(trialBalance: data.trialBalance),
              ],
            ),
          );
        },
      ),
    );
  }
}

class _ErrorView extends StatelessWidget {
  const _ErrorView({required this.error, required this.onRetry});

  final Object? error;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final message = error is ApiException
        ? (error as ApiException).message
        : error.toString();
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Icon(Icons.cloud_off_outlined, size: 40),
            const SizedBox(height: 12),
            const Text(
              'Could not reach the server',
              style: TextStyle(fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 6),
            Text(
              message,
              textAlign: TextAlign.center,
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 6),
            Text(
              'Check the server URL in Settings. Sales can still be '
              'created offline from the Sales tab.',
              textAlign: TextAlign.center,
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 16),
            OutlinedButton.icon(
              onPressed: onRetry,
              icon: const Icon(Icons.refresh_outlined),
              label: const Text('Retry'),
            ),
          ],
        ),
      ),
    );
  }
}

class _SectionTitle extends StatelessWidget {
  const _SectionTitle(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return Text(text, style: Theme.of(context).textTheme.titleMedium);
  }
}

/// Integrity badge: green when the hash chain verifies, red with the
/// broken-row count otherwise (same wording as the web dashboard).
class _IntegrityCard extends StatelessWidget {
  const _IntegrityCard({required this.integrity});

  final IntegrityReport integrity;

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final ok = integrity.ok;
    final background = ok
        ? (isDark ? const Color(0xFF052E16) : AppTokens.okBackground)
        : (isDark ? const Color(0xFF450A0A) : AppTokens.dangerBackground);
    final foreground = ok ? AppTokens.ok : AppTokens.danger;
    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: background,
        borderRadius: BorderRadius.circular(AppTokens.radius),
        border: Border.all(
          color: ok ? AppTokens.ok : AppTokens.danger,
          width: AppTokens.borderWidth,
        ),
      ),
      child: Row(
        children: [
          Icon(
            ok ? Icons.verified_outlined : Icons.warning_amber_outlined,
            color: foreground,
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  ok
                      ? 'SHA-256 Chain Verified (${integrity.checked} rows)'
                      : 'Integrity check FAILED '
                          '(${integrity.broken.length} broken rows)',
                  style: TextStyle(
                    color: foreground,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  integrity.legacy > 0
                      ? '${integrity.legacy} legacy rows skipped '
                          '(written before hash chaining)'
                      : 'Audit log + general ledger hash chains',
                  style: TextStyle(color: foreground, fontSize: 12),
                ),
                if (!ok)
                  for (final broken in integrity.broken.take(3))
                    Padding(
                      padding: const EdgeInsets.only(top: 4),
                      child: MonoText(
                        '${broken.table} ${broken.id}: ${broken.reason}',
                        style: TextStyle(color: foreground, fontSize: 12),
                      ),
                    ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _ProfitCard extends StatelessWidget {
  const _ProfitCard({required this.cogs});

  final CogsReport cogs;

  @override
  Widget build(BuildContext context) {
    final maxValue = [
      cogs.totalRevenue,
      cogs.totalCogs,
      cogs.totalProfit,
    ].fold<double>(0, (m, v) => v > m ? v : m);
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          children: [
            _MoneyBar(
              label: 'Revenue',
              value: cogs.totalRevenue,
              maxValue: maxValue,
              color: AppTokens.accent,
            ),
            const SizedBox(height: 12),
            _MoneyBar(
              label: 'COGS',
              value: cogs.totalCogs,
              maxValue: maxValue,
              color: AppTokens.warn,
            ),
            const SizedBox(height: 12),
            _MoneyBar(
              label: 'Profit',
              value: cogs.totalProfit,
              maxValue: maxValue,
              color: AppTokens.ok,
            ),
            const Divider(height: 24),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Recorded sales'),
                MonoText('${cogs.rows.length}'),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _MoneyBar extends StatelessWidget {
  const _MoneyBar({
    required this.label,
    required this.value,
    required this.maxValue,
    required this.color,
  });

  final String label;
  final double value;
  final double maxValue;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final fraction = maxValue > 0 ? (value / maxValue).clamp(0.0, 1.0) : 0.0;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Text(label),
            MonoText(fmtMoney(value)),
          ],
        ),
        const SizedBox(height: 4),
        SizedBox(
          height: 8,
          child: ClipRRect(
            borderRadius: BorderRadius.circular(4),
            child: LinearProgressIndicator(
              value: fraction,
              backgroundColor: Theme.of(context).dividerColor,
              valueColor: AlwaysStoppedAnimation<Color>(color),
            ),
          ),
        ),
      ],
    );
  }
}

class _StockCard extends StatelessWidget {
  const _StockCard({required this.stock, required this.products});

  final List<StockRow> stock;
  final List<Product> products;

  @override
  Widget build(BuildContext context) {
    final prices = {for (final p in products) p.id: p.price};
    final totalUnits = stock.fold<double>(0, (s, r) => s + r.balance);
    final totalValue = stock.fold<double>(
      0,
      (s, r) => s + r.balance * (prices[r.productId] ?? 0),
    );
    final byProduct = <String, double>{};
    for (final row in stock) {
      byProduct[row.productName] =
          (byProduct[row.productName] ?? 0) + row.balance;
    }
    final top = byProduct.entries.toList()
      ..sort((a, b) => b.value.compareTo(a.value));

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          children: [
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Total units on hand'),
                MonoText(fmtQty(totalUnits)),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Stock value (at catalog price)'),
                MonoText(fmtMoney(totalValue)),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Stock lines'),
                MonoText('${stock.length}'),
              ],
            ),
            if (top.isNotEmpty) ...[
              const Divider(height: 24),
              for (final entry in top.take(5))
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Expanded(
                        child: Text(
                          entry.key,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      MonoText(fmtQty(entry.value)),
                    ],
                  ),
                ),
            ],
          ],
        ),
      ),
    );
  }
}

class _TrialBalanceCard extends StatelessWidget {
  const _TrialBalanceCard({required this.trialBalance});

  final TrialBalance trialBalance;

  @override
  Widget build(BuildContext context) {
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          children: [
            for (final account in trialBalance.accounts)
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Row(
                  children: [
                    Expanded(
                      child: Text(
                        '${account.account}  ${account.name}',
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    MonoText(fmtMoney(account.balance)),
                  ],
                ),
              ),
            const Divider(height: 24),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Total debit'),
                MonoText(fmtMoney(trialBalance.totalDebit)),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Total credit'),
                MonoText(fmtMoney(trialBalance.totalCredit)),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text(
                  'Total balance',
                  style: TextStyle(fontWeight: FontWeight.w600),
                ),
                MonoText(
                  fmtMoney(trialBalance.totalBalance),
                  style: const TextStyle(fontWeight: FontWeight.w600),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
