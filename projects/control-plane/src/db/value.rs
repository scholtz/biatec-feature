use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::Result;

/// A value of a statement. The type is known also without a value.
#[derive(Debug)]
pub enum Param {
    Bool(Option<bool>),
    I32(Option<i32>),
    I64(Option<i64>),
    F64(Option<f64>),
    Text(Option<String>),
    Bytes(Option<Vec<u8>>),
    Uuid(Option<Uuid>),
    Json(Option<Value>),
    Texts(Option<Vec<String>>),
    I64s(Option<Vec<i64>>),
    F64s(Option<Vec<f64>>),
}

/// A value that is stored as JSON.
#[derive(Clone, Debug)]
pub struct Json<T>(pub T);

pub trait Bind {
    fn param(self) -> Result<Param>;
}

/// Everything except `Option`.
pub trait Plain {
    fn wrap(value: Option<Self>) -> Result<Param>
    where
        Self: Sized;
}

impl<T: Plain> Bind for T {
    fn param(self) -> Result<Param> {
        T::wrap(Some(self))
    }
}

impl<T: Plain> Bind for Option<T> {
    fn param(self) -> Result<Param> {
        T::wrap(self)
    }
}

impl<T: Plain + Clone> Bind for &Option<T> {
    fn param(self) -> Result<Param> {
        T::wrap(self.clone())
    }
}

macro_rules! plain {
    ($($type:ty => $kind:ident $convert:expr;)*) => {$(
        impl Plain for $type {
            fn wrap(value: Option<Self>) -> Result<Param> {
                Ok(Param::$kind(value.map($convert)))
            }
        }
    )*};
}
plain! {
    bool => Bool |v| v;
    i32 => I32 |v| v;
    i64 => I64 |v| v;
    f64 => F64 |v| v;
    &str => Text str::to_owned;
    String => Text |v| v;
    &String => Text String::clone;
    Vec<u8> => Bytes |v| v;
    &Vec<u8> => Bytes Vec::clone;
    Uuid => Uuid |v| v;
    Value => Json |v| v;
    Vec<String> => Texts |v| v;
    &Vec<String> => Texts Vec::clone;
    Vec<&String> => Texts |v| v.into_iter().cloned().collect();
    Vec<&str> => Texts |v| v.into_iter().map(str::to_owned).collect();
    &Vec<&str> => Texts |v| v.iter().map(|&s| s.to_owned()).collect();
    &[String] => Texts <[String]>::to_vec;
    Vec<i64> => I64s |v| v;
    Vec<f64> => F64s |v| v;
}

impl<T: Serialize> Plain for Json<T> {
    fn wrap(value: Option<Self>) -> Result<Param> {
        Ok(Param::Json(value.map(|v| serde_json::to_value(v.0)).transpose()?))
    }
}
