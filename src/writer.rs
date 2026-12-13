//! Writing Lua tables as Parquet. Every column is written OPTIONAL (nil = null).

use std::sync::Arc;

use mlua::{Lua, ObjectLike, Result, Table, Value};
use parquet::basic::{Compression, LogicalType, Repetition, TimeUnit, Type as P, ZstdLevel};
use parquet::column::writer::ColumnWriter;
use parquet::data_type::ByteArray;
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use parquet::schema::types::Type;

use crate::convert::{parse_date, parse_timestamp};
use crate::err;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Bool,
    Int,
    Double,
    Str,
    Binary,
    Date,
    Timestamp,
}

impl Kind {
    fn from_name(s: &str) -> Option<Kind> {
        Some(match s {
            "bool" | "boolean" => Kind::Bool,
            "int" | "int64" | "integer" => Kind::Int,
            "double" | "float" | "number" => Kind::Double,
            "string" | "utf8" => Kind::Str,
            "binary" | "bytes" => Kind::Binary,
            "date" => Kind::Date,
            "timestamp" | "datetime" => Kind::Timestamp,
            _ => return None,
        })
    }
}

enum Col {
    Bool(Vec<bool>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    F64(Vec<f64>),
    Bin(Vec<ByteArray>),
}

struct Spec {
    name: String,
    kind: Kind,
}

fn infer(v: &Value, cur: Option<Kind>, col: &str) -> Result<Option<Kind>> {
    let k = match v {
        Value::Nil => return Ok(cur),
        Value::Boolean(_) => Kind::Bool,
        Value::Integer(_) => Kind::Int,
        Value::Number(_) => Kind::Double,
        Value::String(_) => Kind::Str,
        other => {
            return Err(err(format!(
                "column '{col}': unsupported value of type {}",
                other.type_name()
            )))
        }
    };
    Ok(Some(match (cur, k) {
        (None, k) => k,
        (Some(a), b) if a == b => a,
        (Some(Kind::Int), Kind::Double) | (Some(Kind::Double), Kind::Int) => Kind::Double,
        (Some(a), b) => return Err(err(format!(
            "column '{col}': mixed value types ({a:?} and {b:?}); set opts.schema to choose a type"
        ))),
    }))
}

fn parse_compression(s: Option<String>) -> Result<Compression> {
    Ok(match s.as_deref() {
        None | Some("snappy") => Compression::SNAPPY,
        Some("none") | Some("uncompressed") => Compression::UNCOMPRESSED,
        Some("gzip") => Compression::GZIP(Default::default()),
        Some("zstd") => Compression::ZSTD(ZstdLevel::default()),
        Some(x) => {
            return Err(err(format!(
                "unknown compression '{x}' (snappy, gzip, zstd, none)"
            )))
        }
    })
}

fn build_schema(specs: &[Spec]) -> Result<Arc<Type>> {
    let mut fields = Vec::new();
    for s in specs {
        let b = |p, l: Option<LogicalType>| {
            Type::primitive_type_builder(&s.name, p)
                .with_repetition(Repetition::OPTIONAL)
                .with_logical_type(l)
                .build()
                .map(Arc::new)
                .map_err(|e| err(format!("column '{}': {e}", s.name)))
        };
        fields.push(match s.kind {
            Kind::Bool => b(P::BOOLEAN, None)?,
            Kind::Int => b(P::INT64, None)?,
            Kind::Double => b(P::DOUBLE, None)?,
            Kind::Str => b(P::BYTE_ARRAY, Some(LogicalType::String))?,
            Kind::Binary => b(P::BYTE_ARRAY, None)?,
            Kind::Date => b(P::INT32, Some(LogicalType::Date))?,
            Kind::Timestamp => b(
                P::INT64,
                Some(LogicalType::timestamp(true, TimeUnit::MICROS)),
            )?,
        });
    }
    Type::group_type_builder("schema")
        .with_fields(fields)
        .build()
        .map(Arc::new)
        .map_err(|e| err(format!("cannot build schema: {e}")))
}

#[allow(clippy::unnecessary_cast)] // mlua::Integer is not i64 on every Lua flavour
fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(*i as i64),
        Value::Number(n) if n.fract() == 0.0 => Some(*n as i64),
        _ => None,
    }
}

/// Convert one cell. `Ok(None)` is a null.
fn push(col: &mut Col, kind: Kind, v: &Value, name: &str, row: usize) -> Result<bool> {
    let bad = |what: &str| err(format!("column '{name}', row {row}: expected {what}"));
    if v.is_nil() {
        return Ok(false);
    }
    match (col, kind) {
        (Col::Bool(c), Kind::Bool) => match v {
            Value::Boolean(b) => c.push(*b),
            _ => return Err(bad("a boolean")),
        },
        (Col::I64(c), Kind::Int) => c.push(as_i64(v).ok_or_else(|| bad("an integer"))?),
        (Col::I64(c), Kind::Timestamp) => match v {
            Value::String(s) => {
                let s = s.to_str().map_err(|_| bad("a timestamp string"))?;
                c.push(
                    parse_timestamp(&s)
                        .ok_or_else(|| bad("a timestamp like 2024-01-31T13:30:00"))?,
                )
            }
            _ => c.push(as_i64(v).ok_or_else(|| bad("a timestamp string or epoch microseconds"))?),
        },
        (Col::I32(c), Kind::Date) => {
            let days = match v {
                Value::String(s) => {
                    let s = s.to_str().map_err(|_| bad("a date string"))?;
                    parse_date(&s).ok_or_else(|| bad("a date like 2024-01-31"))?
                }
                _ => as_i64(v).ok_or_else(|| bad("a date string or day number"))?,
            };
            c.push(i32::try_from(days).map_err(|_| bad("a date in range"))?)
        }
        (Col::F64(c), Kind::Double) => match v {
            Value::Integer(i) => c.push(*i as f64),
            Value::Number(n) => c.push(*n),
            _ => return Err(bad("a number")),
        },
        (Col::Bin(c), Kind::Str) => match v {
            Value::String(s) => {
                let b = s.as_bytes();
                if std::str::from_utf8(&b).is_err() {
                    return Err(bad(
                        "valid UTF-8 text (use schema type \"binary\" for raw bytes)",
                    ));
                }
                c.push(ByteArray::from(b.to_vec()))
            }
            _ => return Err(bad("a string")),
        },
        (Col::Bin(c), Kind::Binary) => match v {
            Value::String(s) => c.push(ByteArray::from(s.as_bytes().to_vec())),
            _ => return Err(bad("a string")),
        },
        _ => unreachable!(),
    }
    Ok(true)
}

/// Accepts a plain array of records, a `read()` result, or a lua-xlsx sheet (anything
/// with `:totable()` and `.headers`).
fn encode(src: &Value, opts: Option<Table>) -> Result<Vec<u8>> {
    let (rows, headers): (Table, Option<Table>) = match src {
        Value::Table(t) => (t.clone(), t.get::<Option<Table>>("headers")?),
        Value::UserData(u) => {
            let headers = u.get::<Option<Table>>("headers")?;
            let has_cols = match &opts {
                Some(o) => o.get::<Option<Table>>("columns")?.is_some(),
                None => false,
            };
            if headers.is_none() && !has_cols {
                return Err(err(
                    "sheet has no headers: open it with { headers = true } or pass opts.columns",
                ));
            }
            (u.call_method::<Table>("totable", ())?, headers)
        }
        other => {
            return Err(err(format!(
                "rows must be a table or sheet, got {}",
                other.type_name()
            )))
        }
    };
    let nrows = rows.raw_len();

    // Column order: opts.columns, else rows.headers, else sorted union of keys.
    let mut names: Option<Vec<String>> = None;
    if let Some(o) = &opts {
        if let Some(c) = o.get::<Option<Table>>("columns")? {
            names = Some(c.sequence_values::<String>().collect::<Result<_>>()?);
        }
    }
    if names.is_none() {
        if let Some(h) = headers {
            names = Some(h.sequence_values::<String>().collect::<Result<_>>()?);
        }
    }
    let rows_t: Vec<Table> = (1..=nrows)
        .map(|i| match rows.raw_get::<Value>(i)? {
            Value::Table(t) => Ok(t),
            other => Err(err(format!(
                "row {i} must be a table, got {}",
                other.type_name()
            ))),
        })
        .collect::<Result<_>>()?;
    let names = match names {
        Some(n) => n,
        None => {
            let mut set = std::collections::BTreeSet::new();
            for r in &rows_t {
                for pair in r.pairs::<String, Value>() {
                    set.insert(pair?.0);
                }
            }
            set.into_iter().collect()
        }
    };
    if names.is_empty() {
        return Err(err(
            "no columns to write (pass opts.columns for empty or array-style rows)",
        ));
    }

    let overrides = match &opts {
        Some(o) => o.get::<Option<Table>>("schema")?,
        None => None,
    };
    let mut specs = Vec::new();
    for n in &names {
        let forced = match &overrides {
            Some(t) => match t.get::<Option<String>>(n.as_str())? {
                Some(k) => Some(Kind::from_name(&k).ok_or_else(|| {
                    err(format!("column '{n}': unknown type '{k}' (bool, int64, double, string, binary, date, timestamp)"))
                })?),
                None => None,
            },
            None => None,
        };
        let kind = match forced {
            Some(k) => k,
            None => {
                let mut cur = None;
                for r in &rows_t {
                    cur = infer(&r.get::<Value>(n.as_str())?, cur, n)?;
                }
                // An all-null column has no evidence; store it as string.
                cur.unwrap_or(Kind::Str)
            }
        };
        specs.push(Spec {
            name: n.clone(),
            kind,
        });
    }

    let comp = parse_compression(match &opts {
        Some(o) => o.get::<Option<String>>("compression")?,
        None => None,
    })?;
    let rg_size = match &opts {
        Some(o) => o.get::<Option<usize>>("row_group_size")?,
        None => None,
    }
    .unwrap_or(1_000_000)
    .max(1);

    let schema = build_schema(&specs)?;
    let props = Arc::new(WriterProperties::builder().set_compression(comp).build());
    let mut w = SerializedFileWriter::new(Vec::new(), schema, props)
        .map_err(|e| err(format!("cannot start parquet writer: {e}")))?;
    let werr = |e: parquet::errors::ParquetError| err(format!("write failed: {e}"));

    for (ci, chunk) in rows_t.chunks(rg_size).enumerate() {
        let base = ci * rg_size;
        let mut cols = Vec::new();
        let mut defs: Vec<Vec<i16>> = Vec::new();
        for s in &specs {
            let mut col = match s.kind {
                Kind::Bool => Col::Bool(vec![]),
                Kind::Int | Kind::Timestamp => Col::I64(vec![]),
                Kind::Date => Col::I32(vec![]),
                Kind::Double => Col::F64(vec![]),
                Kind::Str | Kind::Binary => Col::Bin(vec![]),
            };
            let mut d = Vec::with_capacity(chunk.len());
            for (i, r) in chunk.iter().enumerate() {
                let v = r.get::<Value>(s.name.as_str())?;
                d.push(i16::from(push(
                    &mut col,
                    s.kind,
                    &v,
                    &s.name,
                    base + i + 1,
                )?));
            }
            cols.push(col);
            defs.push(d);
        }
        let mut rg = w.next_row_group().map_err(werr)?;
        let mut idx = 0;
        while let Some(mut cw) = rg.next_column().map_err(werr)? {
            let d = Some(defs[idx].as_slice());
            match (cw.untyped(), &cols[idx]) {
                (ColumnWriter::BoolColumnWriter(t), Col::Bool(v)) => t.write_batch(v, d, None),
                (ColumnWriter::Int32ColumnWriter(t), Col::I32(v)) => t.write_batch(v, d, None),
                (ColumnWriter::Int64ColumnWriter(t), Col::I64(v)) => t.write_batch(v, d, None),
                (ColumnWriter::DoubleColumnWriter(t), Col::F64(v)) => t.write_batch(v, d, None),
                (ColumnWriter::ByteArrayColumnWriter(t), Col::Bin(v)) => t.write_batch(v, d, None),
                _ => unreachable!("column writer does not match schema"),
            }
            .map_err(werr)?;
            cw.close().map_err(werr)?;
            idx += 1;
        }
        rg.close().map_err(werr)?;
    }
    w.into_inner().map_err(werr)
}

/// parquet.dump(rows [, opts]) -> string
pub fn dump(lua: &Lua, (rows, opts): (Value, Option<Table>)) -> Result<mlua::LuaString> {
    lua.create_string(encode(&rows, opts)?)
}

/// parquet.write(path, rows [, opts])
pub fn write(_: &Lua, (path, rows, opts): (String, Value, Option<Table>)) -> Result<()> {
    let bytes = encode(&rows, opts)?;
    std::fs::write(&path, bytes).map_err(|e| err(format!("cannot write '{path}': {e}")))
}
