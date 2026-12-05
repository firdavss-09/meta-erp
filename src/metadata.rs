use serde::{Deserialize, Serialize};

/// Whole metadata file: catalogs, documents, registers.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Schema {
    #[serde(default)]
    pub catalogs: Vec<CatalogDef>,
    #[serde(default)]
    pub documents: Vec<DocumentDef>,
    #[serde(default)]
    pub registers: Vec<RegisterDef>,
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
    /// Dimensions = what the movement is grouped by (product, warehouse...).
    #[serde(default)]
    pub dimensions: Vec<FieldDef>,
    /// Resources = what changes (quantity, amount...).
    #[serde(default)]
    pub resources: Vec<FieldDef>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct FieldDef {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// For `reference` fields: the catalog this field points to.
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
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
}

impl FieldType {
    /// SQLite column type for a metadata field.
    pub fn sql_type(&self) -> &'static str {
        match self {
            FieldType::String | FieldType::Date | FieldType::Reference | FieldType::Uuid => {
                "TEXT"
            }
            FieldType::Number => "REAL",
            FieldType::Integer | FieldType::Boolean => "INTEGER",
        }
    }
}

/// Load and parse `schema.yaml` (or any YAML file with the same shape).
pub fn load_schema(path: &str) -> anyhow::Result<Schema> {
    let text = std::fs::read_to_string(path)?;
    let schema: Schema = serde_yaml::from_str(&text)?;
    Ok(schema)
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

/// Find the stock register: the first register with a `warehouse`
/// dimension (plus one other dimension), else the first register with
/// exactly two dimensions and one resource.
pub fn stock_register(schema: &Schema) -> Option<StockRegister> {
    for r in &schema.registers {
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
            });
        }
    }
    None
}
