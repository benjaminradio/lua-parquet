//! `require "parquet"` -- read and write Apache Parquet files from Lua and Lus.

mod convert;
mod reader;
mod writer;

use mlua::{Lua, Result, Table};

pub(crate) fn err<S: std::fmt::Display>(msg: S) -> mlua::Error {
    mlua::Error::runtime(msg)
}

#[mlua::lua_module(name = "parquet")]
fn module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set("_VERSION", env!("CARGO_PKG_VERSION"))?;
    m.set("open", lua.create_function(reader::open)?)?;
    m.set("load", lua.create_function(reader::load)?)?;
    m.set("write", lua.create_function(writer::write)?)?;
    m.set("dump", lua.create_function(writer::dump)?)?;
    Ok(m)
}
