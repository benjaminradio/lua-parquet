-- Wraps rows read from Parquet in the same shape lua-xlsx sheets have:
--   data[row].header   data[row][col_n]   data.headers   data.nrows / data.ncols
--   data:totable()  data:col(name|n)  data:row(i)  data:value(row, col)  data:rows()
-- `rows` is an array of tables keyed by header; nulls are absent.
local Frame = {}
Frame.__index = Frame

function Frame:totable()
  local out = {}
  for i = 1, #self do
    local r, plain = self[i], {}
    for _, h in ipairs(self.headers) do plain[h] = rawget(r, h) end
    out[i] = plain
  end
  return out
end

function Frame:col(which)
  local h = type(which) == "number" and self.headers[which] or which
  if h == nil then error("no such column: " .. tostring(which), 2) end
  local out = {}
  for i = 1, #self do out[i] = rawget(self[i], h) end
  return out
end

function Frame:row(i) return self[i] end

function Frame:value(i, which)
  local r = self[i]
  if r == nil then return nil end
  return r[which]
end

function Frame:rows()
  local i = 0
  return function() i = i + 1; return self[i] end
end

return function(rows, headers)
  local rmt = {}
  rmt.__len = function() return #headers end
  rmt.__index = function(r, k)
    if type(k) == "number" then
      local h = headers[k]
      if h ~= nil then return rawget(r, h) end
    end
  end
  for i = 1, #rows do setmetatable(rows[i], rmt) end
  rows.headers = headers
  rows.nrows = #rows
  rows.ncols = #headers
  return setmetatable(rows, Frame)
end
