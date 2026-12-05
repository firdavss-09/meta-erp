use serde::{Deserialize, Serialize};

/// Whole metadata file: catalogs, documents, registers, enums.
/// (v0.2.0: `enums` + register `type`/`periodic` are optional — old
/// schemas without them keep working exactly as before.)
/// (v0.2.0, part 2: `roles` and `jobs` are optional too — a schema
/// without `roles:` runs in open mode, exactly like v0.1.0.)
/// (v0.3.0: `chart_of_accounts` + register `type: accounting` are
/// optional too — a schema without them has no ledger, exactly like
/// v0.2.0. `webhooks:` is optional as well.)
/// (v0.4.0: `reports:` (declarative reports) and register `costing:
/// fifo` are optional too.)
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Schema {
    #[serde(default)]
    pub catalogs: Vec<CatalogDef>,
    #[serde(default)]
    pub documents: Vec<DocumentDef>,
    #[serde(default)]
    pub registers: Vec<RegisterDef>,
    #[serde(default)]
    pub enums: Vec<EnumDef>,
    #[serde(default)]
    pub roles: Vec<RoleDef>,
    #[serde(default)]
    pub jobs: Vec<JobDef>,
    /// Double-entry chart of accounts (step 8.2), e.g. 1010 Cash.
    #[serde(default)]
    pub chart_of_accounts: Vec<AccountDef>,
    /// Outgoing webhooks (step 8.4): which event goes to which URL.
    #[serde(default)]
    pub webhooks: Vec<WebhookDef>,
    /// Declarative reports (step 9.4): the engine generates safe SQL
    /// from these — no hand-written queries, no user SQL.
    #[serde(default)]
    pub reports: Vec<ReportDef>,
}

/// One declarative report (step 9.4, the 1C SKD analog): a source
/// table (a catalog, document, register, or a document's `.lines`),
/// the columns to group by, and the metrics to compute per group.
/// Example: source `sales_invoice.lines`, group_by `[product]`,
/// metrics `[{field: quantity, agg: sum}]` — units sold per product.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ReportDef {
    pub name: String,
    #[serde(default)]
    pub label: String,
    /// `products`, `sales_invoice`, `stock`, or `sales_invoice.lines`.
    pub source: String,
    #[serde(default)]
    pub group_by: Vec<String>,
    #[serde(default)]
    pub metrics: Vec<MetricDef>,
}

/// One metric of a declarative report: an aggregation over a field.
/// `agg` is sum | avg | count | min | max. `count` accepts
/// `field: "*"` (count the rows); the others need a number field.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct MetricDef {
    pub field: String,
    #[serde(default = "default_metric_agg")]
    pub agg: MetricAgg,
}

fn default_metric_agg() -> MetricAgg {
    MetricAgg::Sum
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MetricAgg {
    Sum,
    Avg,
    Count,
    Min,
    Max,
}

impl MetricAgg {
    pub fn sql_fn(&self) -> &'static str {
        match self {
            MetricAgg::Sum => "SUM",
            MetricAgg::Avg => "AVG",
            MetricAgg::Count => "COUNT",
            MetricAgg::Min => "MIN",
            MetricAgg::Max => "MAX",
        }
    }
}

/// One account in the chart of accounts (step 8.2): a code (1010) and
/// a human name (Cash). Postings address accounts by code.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct AccountDef {
    pub code: String,
    #[serde(default)]
    pub name: String,
}

/// One outgoing webhook (step 8.4): every event with this name is
/// POSTed to `url` as JSON by the background outbox worker.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct WebhookDef {
    pub event: String,
    pub url: String,
}

impl Schema {
    /// Find an enum by name (case-insensitive).
    pub fn find_enum(&self, name: &str) -> Option<&EnumDef> {
        self.enums.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// Find an account by code (case-insensitive).
    pub fn find_account(&self, code: &str) -> Option<&AccountDef> {
        self.chart_of_accounts
            .iter()
            .find(|a| a.code.eq_ignore_ascii_case(code))
    }

    /// Auth is on only when the schema declares at least one role.
    /// Without `roles:` the system runs in open mode (v0.1.0 behavior).
    pub fn auth_enabled(&self) -> bool {
        !self.roles.is_empty()
    }

    /// Find a role by name (case-insensitive).
    pub fn find_role(&self, name: &str) -> Option<&RoleDef> {
        self.roles.iter().find(|r| r.name.eq_ignore_ascii_case(name))
    }

    /// Does the named role allow this (entity, action)?
    /// An unknown role allows nothing.
    pub fn role_allows(&self, role_name: &str, entity: &str, action: &str) -> bool {
        let Some(role) = self.find_role(role_name) else {
            return false;
        };
        role.can(entity, action)
    }
}

/// One role: a name plus the (entity, action) pairs it may do.
/// `entity: "*"` means every entity; an action `"*"` means every action.
/// Actions: read, create, update, delete, post, unpost, run (scheduled jobs).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RoleDef {
    pub name: String,
    #[serde(default)]
    pub permissions: Vec<Permission>,
}

impl RoleDef {
    pub fn can(&self, entity: &str, action: &str) -> bool {
        self.permissions.iter().any(|p| {
            (p.entity == "*" || p.entity.eq_ignore_ascii_case(entity))
                && p
                    .actions
                    .iter()
                    .any(|a| a == "*" || a.eq_ignore_ascii_case(action))
        })
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Permission {
    pub entity: String,
    #[serde(default)]
    pub actions: Vec<String>,
}

/// One scheduled job (step 7.4). `type: backup` copies the SQLite file;
/// `type: script` runs a Rhai script in the background.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct JobDef {
    pub name: String,
    #[serde(rename = "type", default)]
    pub job_type: JobType,
    /// Script jobs only: path to the .rhai file, relative to the
    /// schema directory (e.g. `scripts/low_stock_check.rhai`).
    #[serde(default)]
    pub script: Option<String>,
    /// How often the job runs, in seconds (default 3600).
    #[serde(default = "default_job_interval")]
    pub interval_seconds: u64,
}

fn default_job_interval() -> u64 {
    3600
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum JobType {
    #[default]
    Backup,
    Script,
}

/// One enumeration: a closed set of allowed string values.
/// A field with `type: enum, enum: <name>` only accepts these values.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct EnumDef {
    pub name: String,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CatalogDef {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct DocumentDef {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
    /// Tabular part of the document (lines).
    #[serde(default)]
    pub lines: Vec<FieldDef>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RegisterDef {
    pub name: String,
    #[serde(default)]
    pub label: String,
    /// `accumulation` (default) — movements that are summed (stock).
    /// `information` — current values / history (prices, exchange rates).
    #[serde(rename = "type", default)]
    pub register_type: RegisterType,
    /// Information registers only: keep every dated record (price
    /// history) instead of one current row per dimension set.
    #[serde(default)]
    pub periodic: bool,
    /// Dimensions = what the movement is grouped by (product, warehouse...).
    #[serde(default)]
    pub dimensions: Vec<FieldDef>,
    /// Resources = what changes (quantity, amount...).
    #[serde(default)]
    pub resources: Vec<FieldDef>,
    /// Costing mode (step 9.1): `fifo` on an accumulation register
    /// tracks every receipt as a priced batch and computes COGS FIFO
    /// on every sale. Absent = no costing (v0.3.0 behavior).
    #[serde(default)]
    pub costing: Option<Costing>,
}

/// Costing mode of an accumulation register (step 9.1).
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Costing {
    Fifo,
}

/// Register kind (v0.2.0). Defaults to `accumulation`, so schemas
/// written for v0.1.0 keep their meaning.
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RegisterType {
    #[default]
    Accumulation,
    Information,
    /// Double-entry general ledger (v0.3.0): dimensions = [account],
    /// resources = [debit, credit]; written by `post_entry` in Rhai.
    Accounting,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct FieldDef {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// For `reference` fields: the catalog this field points to.
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
    /// For `enum` fields: the enum (from top-level `enums:`) whose
    /// values this field accepts.
    #[serde(rename = "enum", default)]
    pub enum_name: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Number,
    Integer,
    Boolean,
    Date,
    Reference,
    Uuid,
    /// Closed value set — stored as TEXT, validated against the enum.
    Enum,
}

impl FieldType {
    /// SQLite column type for a metadata field.
    pub fn sql_type(&self) -> &'static str {
        match self {
            FieldType::String | FieldType::Date | FieldType::Reference | FieldType::Uuid
            | FieldType::Enum => "TEXT",
            FieldType::Number => "REAL",
            FieldType::Integer | FieldType::Boolean => "INTEGER",
        }
    }
}

/// Load and parse `schema.yaml` (or any YAML file with the same shape).
/// Also validates the schema: every `enum` field must name a defined
/// enum (with at least one value), and enum names must be unique.
/// A bad schema fails fast at startup, not on the first bad write.
pub fn load_schema(path: &str) -> anyhow::Result<Schema> {
    let text = std::fs::read_to_string(path)?;
    let schema: Schema = serde_yaml::from_str(&text)?;
    validate_schema(&schema)?;
    Ok(schema)
}

fn validate_schema(schema: &Schema) -> anyhow::Result<()> {
    use std::collections::HashSet;
    let mut seen: HashSet<String> = HashSet::new();
    for e in &schema.enums {
        if e.values.is_empty() {
            anyhow::bail!("enum '{}' has no values", e.name);
        }
        if !seen.insert(e.name.to_lowercase()) {
            anyhow::bail!("duplicate enum '{}'", e.name);
        }
    }
    let check_fields = |fields: &[FieldDef]| -> anyhow::Result<()> {
        for f in fields {
            if f.field_type == FieldType::Enum {
                let Some(name) = &f.enum_name else {
                    anyhow::bail!("field '{}' has type enum but no `enum:` name", f.name);
                };
                if schema.find_enum(name).is_none() {
                    anyhow::bail!(
                        "field '{}' refers to unknown enum '{}'",
                        f.name,
                        name
                    );
                }
            }
        }
        Ok(())
    };
    for c in &schema.catalogs {
        check_fields(&c.fields)?;
    }
    for d in &schema.documents {
        check_fields(&d.fields)?;
        check_fields(&d.lines)?;
    }
    for r in &schema.registers {
        check_fields(&r.dimensions)?;
        check_fields(&r.resources)?;
    }
    // Roles: unique names.
    let mut seen_roles: HashSet<String> = HashSet::new();
    for role in &schema.roles {
        if !seen_roles.insert(role.name.to_lowercase()) {
            anyhow::bail!("duplicate role '{}'", role.name);
        }
    }
    // Jobs: unique names; a script job must name its script.
    let mut seen_jobs: HashSet<String> = HashSet::new();
    for job in &schema.jobs {
        if !seen_jobs.insert(job.name.to_lowercase()) {
            anyhow::bail!("duplicate job '{}'", job.name);
        }
        if job.job_type == JobType::Script
            && job.script.as_deref().unwrap_or("").is_empty()
        {
            anyhow::bail!("script job '{}' has no `script:` path", job.name);
        }
        if job.interval_seconds == 0 {
            anyhow::bail!("job '{}' has interval_seconds 0", job.name);
        }
    }
    // Chart of accounts (step 8.2): unique, non-empty codes.
    let mut seen_accounts: HashSet<String> = HashSet::new();
    for account in &schema.chart_of_accounts {
        if account.code.trim().is_empty() {
            anyhow::bail!("chart of accounts: an account has an empty code");
        }
        if !seen_accounts.insert(account.code.to_lowercase()) {
            anyhow::bail!("duplicate account code '{}'", account.code);
        }
    }
    // Accounting registers (step 8.2): the shape post_entry and the
    // trial balance assume — one `account` dimension and `debit` +
    // `credit` resources. Anything else fails fast at startup.
    for r in &schema.registers {
        if r.register_type == RegisterType::Accounting {
            let has_account = r.dimensions.iter().any(|f| f.name == "account");
            let has_debit = r.resources.iter().any(|f| f.name == "debit");
            let has_credit = r.resources.iter().any(|f| f.name == "credit");
            if !has_account || !has_debit || !has_credit {
                anyhow::bail!(
                    "accounting register '{}' needs an 'account' dimension and 'debit' + 'credit' resources",
                    r.name
                );
            }
        }
    }
    // Webhooks (step 8.4): an event may have several URLs, but the
    // same (event, url) pair twice is a mistake; URLs must be http(s).
    let mut seen_hooks: HashSet<String> = HashSet::new();
    for hook in &schema.webhooks {
        if hook.event.trim().is_empty() {
            anyhow::bail!("webhook with an empty event");
        }
        if !(hook.url.starts_with("http://") || hook.url.starts_with("https://")) {
            anyhow::bail!(
                "webhook '{}' has a non-http(s) url '{}'",
                hook.event,
                hook.url
            );
        }
        if !seen_hooks.insert(format!(
            "{}\u{1f}{}",
            hook.event.to_lowercase(),
            hook.url.to_lowercase()
        )) {
            anyhow::bail!(
                "duplicate webhook '{}' -> '{}'",
                hook.event,
                hook.url
            );
        }
    }
    // Costing (step 9.1): only accumulation registers can be FIFO.
    for r in &schema.registers {
        if r.costing.is_some() && r.register_type != RegisterType::Accumulation {
            anyhow::bail!(
                "register '{}': costing is only for accumulation registers",
                r.name
            );
        }
    }
    // Declarative reports (step 9.4): unique names; the source must
    // resolve to a catalog, document, register or a document's lines;
    // every group_by column and metric field must exist there.
    let mut seen_reports: HashSet<String> = HashSet::new();
    for report in &schema.reports {
        if report.name.trim().is_empty() {
            anyhow::bail!("a report has an empty name");
        }
        if !seen_reports.insert(report.name.to_lowercase()) {
            anyhow::bail!("duplicate report '{}'", report.name);
        }
        let Some((_, fields)) = report_source_fields(schema, &report.source) else {
            anyhow::bail!(
                "report '{}': unknown source '{}'",
                report.name,
                report.source
            );
        };
        if report.group_by.is_empty() && report.metrics.is_empty() {
            anyhow::bail!(
                "report '{}': needs at least one group_by column or metric",
                report.name
            );
        }
        for col in &report.group_by {
            if !fields.iter().any(|f| f.name == *col) {
                anyhow::bail!(
                    "report '{}': unknown group_by column '{}' in source '{}'",
                    report.name,
                    col,
                    report.source
                );
            }
        }
        for metric in &report.metrics {
            if metric.agg == MetricAgg::Count && metric.field == "*" {
                continue;
            }
            let Some(field) = fields.iter().find(|f| f.name == metric.field) else {
                anyhow::bail!(
                    "report '{}': unknown metric field '{}' in source '{}'",
                    report.name,
                    metric.field,
                    report.source
                );
            };
            if metric.agg != MetricAgg::Count && field.field_type != FieldType::Number
                && field.field_type != FieldType::Integer
            {
                anyhow::bail!(
                    "report '{}': metric '{}' needs a number field, '{}' is {:?}",
                    report.name,
                    metric.field,
                    metric.field,
                    field.field_type
                );
            }
        }
    }
    Ok(())
}

/// Resolve a report source to (table name, its fields). The source is
/// a catalog, document or register name, or `<document>.lines` for a
/// document's tabular section. None when it resolves to nothing.
pub fn report_source_fields(schema: &Schema, source: &str) -> Option<(String, Vec<FieldDef>)> {
    if let Some(lines_source) = source.strip_suffix(".lines") {
        let doc = schema
            .documents
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(lines_source))?;
        return Some((
            format!("document_{}_lines", doc.name),
            doc.lines.clone(),
        ));
    }
    if let Some(entity) = resolve_entity(schema, source) {
        return Some((entity.table(), entity.fields));
    }
    None
}

// ---------------------------------------------------------------------------
// Entity resolution (step 2): one uniform view over catalogs/documents/registers.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityKind {
    Catalog,
    Document,
    Register,
}

impl EntityKind {
    pub fn table_prefix(&self) -> &'static str {
        match self {
            EntityKind::Catalog => "catalog",
            EntityKind::Document => "document",
            EntityKind::Register => "register",
        }
    }
}

/// A resolved entity: what table it lives in, which fields it has.
#[derive(Debug, Clone)]
pub struct EntityDef {
    pub kind: EntityKind,
    pub name: String,
    pub label: String,
    /// Editable fields (header fields for documents).
    pub fields: Vec<FieldDef>,
    /// Document lines (only for documents).
    pub lines: Vec<FieldDef>,
    /// Registers only: accumulation (default) or information.
    pub register_type: RegisterType,
    /// Registers only: periodic information register (dated history).
    pub periodic: bool,
}

impl EntityDef {
    pub fn table(&self) -> String {
        format!("{}_{}", self.kind.table_prefix(), self.name)
    }

    pub fn lines_table(&self) -> String {
        format!("document_{}_lines", self.name)
    }
}

fn display_label(label: &str, name: &str) -> String {
    if label.is_empty() {
        name.to_string()
    } else {
        label.to_string()
    }
}

/// A "stock" register: two dimensions (item + warehouse) and one
/// quantity resource. The item dimension can be named `product`, `part`,
/// ... — the register contract (step 5) is: one dimension is `warehouse`,
/// the other one is the item, and there is exactly one resource.
#[derive(Debug, Clone)]
pub struct StockRegister {
    pub name: String,
    pub item_dim: String,
    pub item_ref: Option<String>,
    pub warehouse_dim: String,
    pub warehouse_ref: Option<String>,
    pub resource: String,
}

impl StockRegister {
    pub fn table(&self) -> String {
        format!("register_{}", self.name)
    }
}

/// Find the stock register: the first ACCUMULATION register with a
/// `warehouse` dimension (plus one other dimension), else the first
/// accumulation register with exactly two dimensions and one resource.
/// Information registers are never a stock register.
pub fn stock_register(schema: &Schema) -> Option<StockRegister> {
    for r in &schema.registers {
        if r.register_type != RegisterType::Accumulation {
            continue;
        }
        if r.dimensions.len() == 2 && r.resources.len() == 1 {
            if let Some(wh) = r.dimensions.iter().find(|f| f.name == "warehouse") {
                let item = r.dimensions.iter().find(|f| f.name != "warehouse")?;
                return Some(StockRegister {
                    name: r.name.clone(),
                    item_dim: item.name.clone(),
                    item_ref: item.reference.clone(),
                    warehouse_dim: wh.name.clone(),
                    warehouse_ref: wh.reference.clone(),
                    resource: r.resources[0].name.clone(),
                });
            }
        }
    }
    for r in &schema.registers {
        if r.register_type != RegisterType::Accumulation {
            continue;
        }
        if r.dimensions.len() == 2 && r.resources.len() == 1 {
            let (a, b) = (&r.dimensions[0], &r.dimensions[1]);
            return Some(StockRegister {
                name: r.name.clone(),
                item_dim: a.name.clone(),
                item_ref: a.reference.clone(),
                warehouse_dim: b.name.clone(),
                warehouse_ref: b.reference.clone(),
                resource: r.resources[0].name.clone(),
            });
        }
    }
    None
}

/// Find a register definition by name (case-insensitive).
pub fn resolve_register<'s>(schema: &'s Schema, name: &str) -> Option<&'s RegisterDef> {
    schema
        .registers
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
}

/// Find a declarative report by name (case-insensitive, step 9.4).
pub fn find_report<'s>(schema: &'s Schema, name: &str) -> Option<&'s ReportDef> {
    schema
        .reports
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
}

/// The FIFO stock register (step 9.1): the first accumulation
/// register with `costing: fifo`. None when the schema has no costing.
pub fn fifo_register(schema: &Schema) -> Option<&RegisterDef> {
    schema
        .registers
        .iter()
        .find(|r| r.register_type == RegisterType::Accumulation && r.costing == Some(Costing::Fifo))
}

/// The double-entry ledger: the first register of type `accounting`,
/// if the schema declares one (step 8.2). A schema without it has no
/// ledger — `post_entry` then fails loudly instead of silently
/// dropping the entry.
pub fn accounting_register(schema: &Schema) -> Option<&RegisterDef> {
    schema
        .registers
        .iter()
        .find(|r| r.register_type == RegisterType::Accounting)
}

/// Find an entity by name (case-insensitive: `/api/Products` == `/api/products`).
pub fn resolve_entity(schema: &Schema, name: &str) -> Option<EntityDef> {
    for c in &schema.catalogs {
        if c.name.eq_ignore_ascii_case(name) {
            return Some(EntityDef {
                kind: EntityKind::Catalog,
                name: c.name.clone(),
                label: display_label(&c.label, &c.name),
                fields: c.fields.clone(),
                lines: vec![],
                register_type: RegisterType::Accumulation,
                periodic: false,
            });
        }
    }
    for d in &schema.documents {
        if d.name.eq_ignore_ascii_case(name) {
            return Some(EntityDef {
                kind: EntityKind::Document,
                name: d.name.clone(),
                label: display_label(&d.label, &d.name),
                fields: d.fields.clone(),
                lines: d.lines.clone(),
                register_type: RegisterType::Accumulation,
                periodic: false,
            });
        }
    }
    for r in &schema.registers {
        if r.name.eq_ignore_ascii_case(name) {
            let mut fields = r.dimensions.clone();
            fields.extend(r.resources.clone());
            return Some(EntityDef {
                kind: EntityKind::Register,
                name: r.name.clone(),
                label: display_label(&r.label, &r.name),
                fields,
                lines: vec![],
                register_type: r.register_type,
                periodic: r.periodic,
            });
        }
    }
    None
}
