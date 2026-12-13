"""Regenerate tests/fixtures/sample.parquet (needs pyarrow). Written by an
independent producer so the Lua reader is tested against a non-Rust writer."""
import datetime as dt
import pyarrow as pa
import pyarrow.parquet as pq

t = pa.table({
    "id":     pa.array([1, 2, 3], pa.int64()),
    "small":  pa.array([7, None, 9], pa.int8()),
    "name":   pa.array(["Ada", "Grace", None], pa.string()),
    "score":  pa.array([1.5, 2.25, None], pa.float64()),
    "ok":     pa.array([True, False, True], pa.bool_()),
    "born":   pa.array([dt.date(1815, 12, 10), dt.date(1906, 12, 9), None], pa.date32()),
    "seen":   pa.array([dt.datetime(2024, 1, 31, 13, 30), None, dt.datetime(2024, 2, 1, 0, 0, 5, 250000)],
                       pa.timestamp("us")),
    "tags":   pa.array([["a", "b"], [], None], pa.list_(pa.string())),
    "nested": pa.array([{"x": 1, "y": "p"}, None, {"x": 3, "y": "r"}],
                       pa.struct([("x", pa.int32()), ("y", pa.string())])),
})
pq.write_table(t, "tests/fixtures/sample.parquet", compression="zstd", row_group_size=2)
