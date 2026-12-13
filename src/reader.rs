//! Parquet file userdata: schema/metadata inspection and row reading.

use std::sync::Arc;

use bytes::Bytes;
use mlua::{Lua, MetaMethod, Result, Table, UserData, UserDataFields, UserDataMethods, Value};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::{Field, Row};
use parquet::schema::types::Type;

use crate::convert::{fmt_date, fmt_timestamp};
use crate::err;

pub struct ParquetFile {
    reader: SerializedFileReader<Bytes>,
    columns: Vec<String>,
}

pub fn load(_: &Lua, bytes: mlua::LuaString) -> Result<ParquetFile> {
    from_bytes(Bytes::copy_from_slice(&bytes.as_bytes()))
}

pub fn open(_: &Lua, path: String) -> Result<ParquetFile> {
    let data = std::fs::read(&path).map_err(|e| err(format!("cannot open '{path}': {e}")))?;
    from_bytes(Bytes::from(data))
}

fn from_bytes(bytes: Bytes) -> Result<ParquetFile> {
    let reader = SerializedFileReader::new(bytes)
        .map_err(|e| err(format!("cannot read parquet file: {e}")))?;
    let columns = reader
        .metadata()
        .file_metadata()
        .schema()
        .get_fields()
        .iter()
        .map(|f| f.name().to_string())
        .collect();
    Ok(ParquetFile { reader, columns })
}

#[derive(Clone, Copy, PartialEq)]
enum Dates {
    Iso,
    Raw,
}

struct ReadOpts {
    columns: Option<Vec<String>>,
    limit: Option<usize>,
    offset: usize,
    dates: Dates,
    columnar: bool,
    plain: bool,
}

impl ReadOpts {
    fn parse(opts: Option<Table>) -> Result<Self> {
        let mut o = ReadOpts {
            columns: None,
            limit: None,
            offset: 0,
            dates: Dates::Iso,
            columnar: false,
            plain: false,
        };
        let Some(t) = opts else { return Ok(o) };
        if let Some(c) = t.get::<Option<Table>>("columns")? {
            o.columns = Some(c.sequence_values::<String>().collect::<Result<_>>()?);
        }
        o.limit = t.get::<Option<usize>>("limit")?;
        o.offset = t.get::<Option<usize>>("offset")?.unwrap_or(0);
        o.columnar = t.get::<Option<bool>>("columnar")?.unwrap_or(false);
        o.plain = t.get::<Option<bool>>("plain")?.unwrap_or(false);
        match t.get::<Option<String>>("dates")?.as_deref() {
            None | Some("iso") => {}
            Some("raw") => o.dates = Dates::Raw,
            Some(x) => {
                return Err(err(format!(
                    "unknown dates mode '{x}', expected \"iso\" or \"raw\""
                )))
            }
        }
        Ok(o)
    }
}

fn field_to_lua(lua: &Lua, f: &Field, dates: Dates) -> Result<Value> {
    Ok(match f {
        Field::Null => Value::Nil,
        Field::Bool(b) => Value::Boolean(*b),
        Field::Byte(v) => Value::Integer((*v).into()),
        Field::Short(v) => Value::Integer((*v).into()),
        Field::Int(v) => Value::Integer((*v).into()),
        Field::Long(v) => Value::Integer(*v as _),
        Field::UByte(v) => Value::Integer((*v).into()),
        Field::UShort(v) => Value::Integer((*v).into()),
        Field::UInt(v) => Value::Integer((*v).into()),
        Field::ULong(v) => match i64::try_from(*v) {
            Ok(i) => Value::Integer(i as _),
            Err(_) => Value::Number(*v as f64),
        },
        Field::Float(v) => Value::Number(f64::from(*v)),
        Field::Double(v) => Value::Number(*v),
        Field::Str(s) => Value::String(lua.create_string(s)?),
        Field::Bytes(b) => Value::String(lua.create_string(b.data())?),
        Field::Date(d) => match dates {
            Dates::Iso => Value::String(lua.create_string(fmt_date(i64::from(*d)))?),
            Dates::Raw => Value::Integer((*d).into()),
        },
        Field::TimestampMillis(t) => match dates {
            Dates::Iso => Value::String(lua.create_string(fmt_timestamp(t.saturating_mul(1000)))?),
            Dates::Raw => Value::Integer(*t as _),
        },
        Field::TimestampMicros(t) => match dates {
            Dates::Iso => Value::String(lua.create_string(fmt_timestamp(*t))?),
            Dates::Raw => Value::Integer(*t as _),
        },
        Field::Group(row) => Value::Table(row_to_table(lua, row, dates)?),
        Field::ListInternal(list) => {
            let t = lua.create_table()?;
            for (i, e) in list.elements().iter().enumerate() {
                t.raw_set(i + 1, field_to_lua(lua, e, dates)?)?;
            }
            Value::Table(t)
        }
        Field::MapInternal(map) => {
            let t = lua.create_table()?;
            for (k, v) in map.entries() {
                let k = field_to_lua(lua, k, dates)?;
                if !k.is_nil() {
                    t.raw_set(k, field_to_lua(lua, v, dates)?)?;
                }
            }
            Value::Table(t)
        }
        // Decimals, times, float16, ...: use the crate's text form; numbers where they parse.
        other => {
            let s = other.to_string();
            match s.parse::<f64>() {
                Ok(n) => Value::Number(n),
                Err(_) => Value::String(lua.create_string(s)?),
            }
        }
    })
}

fn row_to_table(lua: &Lua, row: &Row, dates: Dates) -> Result<Table> {
    let t = lua.create_table()?;
    for (name, f) in row.get_column_iter() {
        let v = field_to_lua(lua, f, dates)?;
        if !v.is_nil() {
            t.raw_set(name.as_str(), v)?;
        }
    }
    Ok(t)
}

fn physical(t: &Type) -> &'static str {
    use parquet::basic::Type as P;
    match t.get_physical_type() {
        P::BOOLEAN => "BOOLEAN",
        P::INT32 => "INT32",
        P::INT64 => "INT64",
        P::INT96 => "INT96",
        P::FLOAT => "FLOAT",
        P::DOUBLE => "DOUBLE",
        P::BYTE_ARRAY => "BYTE_ARRAY",
        P::FIXED_LEN_BYTE_ARRAY => "FIXED_LEN_BYTE_ARRAY",
    }
}

fn describe(lua: &Lua, t: &Arc<Type>) -> Result<Table> {
    let o = lua.create_table()?;
    o.set("name", t.name())?;
    let info = t.get_basic_info();
    if info.has_repetition() {
        o.set(
            "nullable",
            info.repetition() != parquet::basic::Repetition::REQUIRED,
        )?;
        o.set(
            "repeated",
            info.repetition() == parquet::basic::Repetition::REPEATED,
        )?;
    }
    if let Some(l) = info.logical_type_ref() {
        o.set("logical", format!("{l:?}"))?;
    } else if info.converted_type() != parquet::basic::ConvertedType::NONE {
        o.set("logical", format!("{}", info.converted_type()))?;
    }
    if t.is_primitive() {
        o.set("type", physical(t))?;
    } else {
        o.set("type", "GROUP")?;
        let kids = lua.create_table()?;
        for (i, c) in t.get_fields().iter().enumerate() {
            kids.raw_set(i + 1, describe(lua, c)?)?;
        }
        o.set("fields", kids)?;
    }
    Ok(o)
}

impl ParquetFile {
    fn meta(&self) -> &parquet::file::metadata::ParquetMetaData {
        self.reader.metadata()
    }

    fn read(&self, lua: &Lua, opts: Option<Table>) -> Result<Table> {
        let o = ReadOpts::parse(opts)?;
        let root = self.meta().file_metadata().schema();
        let projection = match &o.columns {
            None => None,
            Some(names) => {
                let mut fields = Vec::new();
                for n in names {
                    let f = root
                        .get_fields()
                        .iter()
                        .find(|f| f.name() == n)
                        .ok_or_else(|| err(format!("no column named '{n}'")))?;
                    fields.push(f.clone());
                }
                Some(
                    Type::group_type_builder(root.name())
                        .with_fields(fields)
                        .build()
                        .map_err(|e| err(format!("bad column selection: {e}")))?,
                )
            }
        };
        let names: Vec<String> = o.columns.clone().unwrap_or_else(|| self.columns.clone());
        let iter = self
            .reader
            .get_row_iter(projection)
            .map_err(|e| err(format!("cannot read rows: {e}")))?
            .skip(o.offset)
            .take(o.limit.unwrap_or(usize::MAX));

        let out = lua.create_table()?;
        let cols: Vec<Table> = if o.columnar {
            names
                .iter()
                .map(|_| lua.create_table())
                .collect::<Result<_>>()?
        } else {
            Vec::new()
        };
        let mut n = 0usize;
        for row in iter {
            let row = row.map_err(|e| err(format!("cannot read row {}: {e}", o.offset + n + 1)))?;
            n += 1;
            if o.columnar {
                for (i, (_, f)) in row.get_column_iter().enumerate() {
                    cols[i].raw_set(n, field_to_lua(lua, f, o.dates)?)?;
                }
            } else {
                out.raw_set(n, row_to_table(lua, &row, o.dates)?)?;
            }
        }
        if o.columnar {
            for (name, col) in names.iter().zip(cols) {
                out.raw_set(name.as_str(), col)?;
            }
            out.raw_set("n", n)?;
            return Ok(out);
        }
        if o.plain {
            return Ok(out);
        }
        let wrap: mlua::Function = lua
            .load(include_str!("frame.lua"))
            .set_name("=parquet.frame")
            .eval()?;
        wrap.call((out, lua.create_sequence_from(names)?))
    }
}

impl UserData for ParquetFile {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("nrows", |_, s| Ok(s.meta().file_metadata().num_rows()));
        f.add_field_method_get("ncols", |_, s| Ok(s.columns.len()));
        f.add_field_method_get("num_row_groups", |_, s| Ok(s.meta().num_row_groups()));
        f.add_field_method_get("created_by", |_, s| {
            Ok(s.meta().file_metadata().created_by().map(str::to_string))
        });
        f.add_field_method_get("columns", |lua, s| {
            lua.create_sequence_from(s.columns.iter().cloned())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Len, |_, s, ()| {
            Ok(s.meta().file_metadata().num_rows())
        });
        m.add_method("columns", |lua, s, ()| {
            lua.create_sequence_from(s.columns.iter().cloned())
        });
        m.add_method("schema", |lua, s, ()| {
            let out = lua.create_table()?;
            for (i, f) in s
                .meta()
                .file_metadata()
                .schema()
                .get_fields()
                .iter()
                .enumerate()
            {
                out.raw_set(i + 1, describe(lua, f)?)?;
            }
            Ok(out)
        });
        // Key/value metadata written by the producer (e.g. pandas / arrow schemas).
        m.add_method("metadata", |lua, s, ()| {
            let out = lua.create_table()?;
            if let Some(kvs) = s.meta().file_metadata().key_value_metadata() {
                for kv in kvs {
                    if let Some(v) = &kv.value {
                        out.set(kv.key.as_str(), v.as_str())?;
                    }
                }
            }
            Ok(out)
        });
        m.add_method("read", |lua, s, opts: Option<Table>| s.read(lua, opts));
    }
}
