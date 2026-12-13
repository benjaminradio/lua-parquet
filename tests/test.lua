-- Usage: lua tests/test.lua [cpath-pattern] [fixture]
--   e.g. lua tests/test.lua "./target/release/lib?.so"
if arg[1] then package.cpath = arg[1] .. ";" .. package.cpath end
local fixture = arg[2] or "tests/fixtures/sample.parquet"
local parquet = require("parquet")

local passed = 0
local function eq(got, want, msg)
  if got ~= want then
    error(("%s: expected %s, got %s"):format(msg or "assertion", tostring(want), tostring(got)), 2)
  end
  passed = passed + 1
end
local function fails(fn, pattern, msg)
  local ok, e = pcall(fn)
  if ok then error((msg or "expected an error") .. " but call succeeded", 2) end
  if pattern and not tostring(e):find(pattern, 1, true) then
    error(("%s: error %q does not contain %q"):format(msg or "error", tostring(e), pattern), 2)
  end
  passed = passed + 1
end

-- reading a file written by pyarrow ------------------------------------------
local f = parquet.open(fixture)
eq(f.nrows, 3); eq(#f, 3); eq(f.ncols, 9); eq(f.num_row_groups, 2)
eq(f.columns[1], "id"); eq(f.columns[9], "nested")
local sch = f:schema()
eq(sch[1].name, "id"); eq(sch[1].type, "INT64"); eq(sch[1].nullable, true)
eq(sch[3].type, "BYTE_ARRAY")
eq(sch[8].type, "GROUP")

local rows = f:read()
eq(#rows, 3)
eq(rows[1].id, 1); eq(math.type(rows[1].id), "integer")
eq(rows[1].small, 7); eq(rows[2].small, nil)
eq(rows[1].name, "Ada"); eq(rows[3].name, nil)
eq(rows[2].score, 2.25); eq(rows[3].score, nil)
eq(rows[2].ok, false)
eq(rows[1].born, "1815-12-10"); eq(rows[3].born, nil)
eq(rows[1].seen, "2024-01-31T13:30:00"); eq(rows[3].seen, "2024-02-01T00:00:05.250000")
eq(#rows[1].tags, 2); eq(rows[1].tags[2], "b")
eq(rows[1].nested.x, 1); eq(rows[3].nested.y, "r")

local sub = f:read{ columns = { "name", "id" }, offset = 1, limit = 1 }
eq(#sub, 1); eq(sub[1].name, "Grace"); eq(sub[1].id, 2); eq(sub[1].score, nil)
local col = f:read{ columnar = true, columns = { "id", "name" } }
eq(col.n, 3); eq(col.id[3], 3); eq(col.name[2], "Grace")
eq(f:read{ dates = "raw" }[1].born, -56270)
fails(function() f:read{ columns = { "nope" } } end, "no column named")
fails(function() f:read{ dates = "x" } end, "unknown dates")
fails(function() parquet.open("/nonexistent.parquet") end, "cannot open")
fails(function() parquet.load("not parquet") end, "cannot read parquet")

-- round trip ----------------------------------------------------------------
local data = {
  { id = 1, name = "alpha", score = 1.5,  ok = true,  day = "2024-01-31", ts = "2024-01-31T13:30:00", raw = "\0\1\2" },
  { id = 2, name = "beta",  score = 2,    ok = false, day = "1969-12-31", ts = "1969-12-31T23:59:59.5" },
  { id = 3,                 score = nil,  ok = nil },
}
local opts = {
  columns = { "id", "name", "score", "ok", "day", "ts", "raw" },
  schema  = { day = "date", ts = "timestamp", raw = "binary" },
}
for _, comp in ipairs{ "snappy", "zstd", "gzip", "none" } do
  opts.compression = comp
  local back = parquet.load(parquet.dump(data, opts))
  eq(back.nrows, 3, comp)
  local r = back:read()
  eq(r[1].id, 1, comp); eq(r[2].name, "beta", comp); eq(r[3].name, nil, comp)
  eq(r[2].score, 2.0, comp); eq(math.type(r[2].score), "float", comp)
  eq(r[1].ok, true, comp); eq(r[3].ok, nil, comp)
  eq(r[1].day, "2024-01-31", comp); eq(r[2].day, "1969-12-31", comp)
  eq(r[1].ts, "2024-01-31T13:30:00", comp); eq(r[2].ts, "1969-12-31T23:59:59.500000", comp)
  eq(r[1].raw, "\0\1\2", comp)
end

-- types, multiple row groups, files -----------------------------------------
local big = {}
for i = 1, 25 do big[i] = { n = i, half = i / 2 } end
local back = parquet.load(parquet.dump(big, { row_group_size = 10 }))
eq(back.num_row_groups, 3); eq(back.nrows, 25)
eq(back.columns[1], "half")                      -- default order: sorted keys
local rr = back:read()
eq(rr[25].n, 25); eq(rr[25].half, 12.5); eq(math.type(rr[1].n), "integer")

local path = os.tmpname()
parquet.write(path, data, opts)
eq(parquet.open(path):read()[2].name, "beta")
os.remove(path)

-- headers from a sheet-like table keep column order
local sheet = { { b = 1, a = 2 }, headers = { "b", "a" } }
eq(parquet.load(parquet.dump(sheet)).columns[1], "b")

-- errors
fails(function() parquet.dump({ { a = 1 }, { a = "x" } }) end, "mixed value types")
fails(function() parquet.dump({ { a = "\xff" } }) end, "valid UTF-8")
fails(function() parquet.dump({ { a = {} } }) end, "unsupported value")
fails(function() parquet.dump({ { a = "2024-13-99x" } }, { schema = { a = "date" } }) end, "expected a date")
fails(function() parquet.dump({ { a = 1 } }, { compression = "lz99" }) end, "unknown compression")
fails(function() parquet.dump({ { a = 1 } }, { schema = { a = "uuid" } }) end, "unknown type")
fails(function() parquet.dump({}) end, "no columns")

print(("ok: %d assertions passed"):format(passed))
