# lua-parquet

A native Lua module (Rust, [mlua](https://github.com/mlua-rs/mlua) +
the Apache [`parquet`](https://crates.io/crates/parquet) crate) for **reading and
writing** Parquet files. It is the columnar-file sibling of
[lua-xlsx](https://github.com/benjaminradio/lua-xlsx) and shares its build, release and
API conventions: rows of plain Lua tables, `data[row].column`, errors raised as Lua errors.
It is an ordinary Lua C module, so it works with stock Lua 5.1–5.5.

```lua
local parquet = require("parquet")

parquet.write("people.parquet", {
  { name = "Ada",   age = 36, joined = "2024-01-31" },
  { name = "Grace", age = 45 },                       -- nil = null
}, { columns = { "name", "age", "joined" }, schema = { joined = "date" } })

local f = parquet.open("people.parquet")
print(f.nrows, f.columns[1])                          -- 2   name
local rows = f:read()
print(rows[1].name, rows[2].joined)                   -- Ada nil
```

## Working with lua-xlsx (and other tools)

The libraries are standalone; they just agree on a shape. `f:read()` returns the same
kind of object as a lua-xlsx sheet opened with `headers = true`:

```lua
local data = parquet.open("sales.parquet"):read()
data[1].Region, data[1][2]      -- by header or by column number
data.headers, data.nrows, data.ncols
data:col("Amount"), data:row(3), data:value(3, "Amount")
data:totable()                  -- plain rows keyed by header (what Lus queries expect)
for row in data:rows() do ... end
```

`write`/`dump` take a plain array of records, a `read()` result, or an xlsx sheet directly
(anything with `:totable()` and `.headers`), so conversion in either direction is one call:

```lua
local sheet = xlsx.open("report.xlsx"):sheet("Sales", { headers = true, range = "A3:" })
parquet.write("sales.parquet", sheet)                       -- xlsx -> parquet

local rows = parquet.open("sales.parquet"):read()
parquet.write("copy.parquet", rows, { compression = "zstd" })  -- parquet -> parquet
```

Pass `{ plain = true }` to `read` for bare row tables (no metatables, fastest).
The test suite checks this against a real lua-xlsx build when run as
`lua tests/test.lua "./target/release/lib?.so" tests/fixtures/sample.parquet path/to/sample.xlsx`
(with `xlsx.so` on `package.cpath`).

## Install / build

Same as lua-xlsx: download a release archive for your Lua version, or

```sh
cargo build --release                                          # Lua 5.4 (default)
cargo build --release --no-default-features --features lua53   # lua51 … lua55
lua tests/test.lua "./target/release/lib?.so"
```

`tests/fixtures/sample.parquet` was produced by pyarrow (`tests/make_fixture.py`).

## Reading

```lua
local f = parquet.open(path)       -- from a file
local f = parquet.load(bytes)      -- from a string in memory
```

| | |
|---|---|
| `f.nrows`, `#f`, `f.ncols`, `f.num_row_groups`, `f.created_by` | file facts |
| `f.columns` / `f:columns()` | top-level column names, in file order |
| `f:schema()` | array of `{name=, type=, logical=, nullable=, fields=}` (`fields` for nested groups) |
| `f:metadata()` | the file's key/value metadata as a table |
| `f:read([opts])` | a lua-xlsx-style data object: `data[row].column`, `data[row][n]`, `data.headers`; nulls are absent |

`read` options: `columns` (projection, `{"id","name"}`), `offset`, `limit`,
`plain` (bare row tables), `dates` (`"iso"` default, or `"raw"` for day / epoch numbers), `columnar = true`
(returns `{ name = {values…}, n = rowcount }` instead of rows; nulls leave holes, use `n`).

### Values

| Parquet | Lua |
|---|---|
| boolean | boolean |
| int8…int64, uint8…uint32 | integer (uint64 > 2^63 becomes float) |
| float, double | float |
| string, binary | string (bytes as stored) |
| date | `"2024-01-31"` |
| timestamp (ms / µs) | `"2024-01-31T13:30:00"` (fraction only when non-zero; UTC) |
| list | array |
| struct | table keyed by field name |
| map | table keyed by the map keys |
| decimal and other types | number if the text form parses, else string |
| null | `nil` |

## Writing

```lua
parquet.write(path, rows [, opts])
local bytes = parquet.dump(rows [, opts])
```

`rows` is an array of records, a `read()` result, or a lua-xlsx sheet. Column order is `opts.columns`, else `rows.headers`,
else the sorted union of keys (Lua tables have no stable key order, so pass `columns`
when order matters). All columns are written nullable; `nil` is null.

Types are inferred per column: boolean → `BOOLEAN`, integers → `INT64`,
any float (or int/float mix) → `DOUBLE`, strings → UTF-8 `BYTE_ARRAY`.
A column with mixed kinds is an error. An all-nil column is stored as string.
Override with `opts.schema = { col = "bool" | "int64" | "double" | "string" | "binary" | "date" | "timestamp" }`;
`date` and `timestamp` accept ISO strings (or day / epoch-microsecond numbers).

Other options: `compression` (`"snappy"` default, `"zstd"`, `"gzip"`, `"none"`),
`row_group_size` (default 1,000,000).

## Limitations (v0.1)

* Flat output only: writing nested lists/structs/maps is not supported (reading them is).
* The whole file is read into / built in memory; no streaming or predicate pushdown.
* Timestamps are treated as UTC and written with microsecond precision.
* Tested on Lua 5.4 locally; other Lua versions and Windows are built by CI/release but not executed.
