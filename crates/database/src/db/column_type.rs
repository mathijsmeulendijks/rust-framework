//! Column types that an application or a package defines.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use crate::Result;

use super::Driver;

/// A Rust type for a database type that Laravel doesn't know, such as PostgreSQL's `inet` or
/// PostGIS's `geometry`.
///
/// Put [`#[db::column_type]`](macro@crate::db::column_type) on the implementation. The type, and an
/// `Option` of it, then works as a model field, a `FromRow` field, and a value in
/// [`db::query!`](macro@crate::db::query), [`db::raw!`](macro@crate::db::raw), and the query builder.
/// Add its column in a migration with [`Blueprint::custom`](crate::db::schema::Blueprint::custom).
pub trait ColumnType: Clone + fmt::Debug + PartialEq + Send + Sync + 'static {
    /// The type's name on `driver`, such as `inet`. Laravel writes it into SQL as it is.
    ///
    /// # Errors
    ///
    /// Return an error for a database that doesn't have the type.
    fn sql_type(driver: Driver) -> Result<Cow<'static, str>>;

    /// This value as `driver` reads it.
    ///
    /// # Errors
    ///
    /// Return an error for a value that the database can't store.
    fn encode(&self, driver: Driver) -> Result<EncodedColumn>;

    /// Build the value from a column that isn't NULL.
    ///
    /// # Errors
    ///
    /// Return an error when the column has another type, or its bytes aren't valid.
    fn decode(column: RawColumn<'_>) -> Result<Self>;

    /// The SQL that binds a value of this type, where `parameter` is the driver's placeholder.
    ///
    /// By default, PostgreSQL casts the parameter to [`sql_type`](Self::sql_type), so it can choose
    /// between overloaded functions, and other databases use the parameter alone. Override it for a
    /// type that needs a conversion function, such as `ST_GeomFromWKB(?)`. The SQL must contain
    /// `parameter` exactly once.
    ///
    /// # Errors
    ///
    /// Returns an error for a database that doesn't have the type.
    fn bind_sql(driver: Driver, parameter: &str) -> Result<String> {
        let sql_type = Self::sql_type(driver)?;
        Ok(match driver {
            Driver::Postgres => format!("{parameter}::{sql_type}"),
            Driver::MySql | Driver::MariaDb | Driver::Sqlite => parameter.to_owned(),
        })
    }
}

/// A value that [`ColumnType::encode`] sends to the database.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodedColumn {
    /// The type's text form, such as `192.168.0.1/24`.
    Text(String),
    /// The type's binary form. On PostgreSQL, this is what the type's `receive` function reads.
    Binary(Vec<u8>),
}

/// A column's undecoded value, which [`Row::raw`](crate::db::Row::raw) returns.
#[derive(Clone, Copy)]
pub struct RawColumn<'a> {
    pub(super) driver: Driver,
    pub(super) type_name: &'a str,
    pub(super) bytes: &'a [u8],
}

impl<'a> RawColumn<'a> {
    /// The database that sent the value. MariaDB rows report [`Driver::MySql`], because both
    /// databases send rows in the same format.
    #[must_use]
    pub const fn driver(&self) -> Driver {
        self.driver
    }

    /// The database's name for the column's type, in lowercase, such as `inet`.
    ///
    /// SQLite reports how it stored the value, which is `text` or `blob`. MySQL and MariaDB don't
    /// tell similar types apart: a `text` column can report `blob`, and an `enum` column `char`.
    #[must_use]
    pub const fn type_name(&self) -> &'a str {
        self.type_name
    }

    /// The value as the database sent it. PostgreSQL sends the binary form that the type's `send`
    /// function writes.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

/// Shows the length instead of the bytes, which can be private data.
impl fmt::Debug for RawColumn<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RawColumn")
            .field("driver", &self.driver)
            .field("type_name", &self.type_name)
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// A [`ColumnType`] value, or a NULL of its type, that a [`Value::Custom`](crate::db::Value::Custom)
/// binds.
#[derive(Clone)]
pub struct CustomValue<'a> {
    id: TypeId,
    bind_sql: fn(Driver, &str) -> Result<String>,
    value: Option<Held<'a>>,
}

#[derive(Clone)]
enum Held<'a> {
    Borrowed(&'a dyn Encode),
    Owned(Arc<dyn Encode>),
    /// Encoded for the database that a query runs on, which happens once, just before it's sent.
    Encoded(EncodedColumn),
}

impl Held<'_> {
    /// The value, unless it's already encoded.
    fn get(&self) -> Option<&dyn Encode> {
        match self {
            Self::Borrowed(value) => Some(*value),
            Self::Owned(value) => Some(value.as_ref()),
            Self::Encoded(_) => None,
        }
    }
}

/// The part of [`ColumnType`] that works without knowing the type.
trait Encode: Any + fmt::Debug + Send + Sync {
    fn encode(&self, driver: Driver) -> Result<EncodedColumn>;
    fn same(&self, other: &dyn Encode) -> bool;
    fn to_shared(&self) -> Arc<dyn Encode>;
}

impl<T: ColumnType> Encode for T {
    fn encode(&self, driver: Driver) -> Result<EncodedColumn> {
        ColumnType::encode(self, driver)
    }

    fn same(&self, other: &dyn Encode) -> bool {
        (other as &dyn Any).downcast_ref::<T>() == Some(self)
    }

    fn to_shared(&self) -> Arc<dyn Encode> {
        Arc::new(self.clone())
    }
}

impl<'a> CustomValue<'a> {
    /// Hold `value`.
    pub fn new<T: ColumnType>(value: T) -> Self {
        Self::of::<T>(Some(Held::Owned(Arc::new(value))))
    }

    /// Hold a reference to `value`.
    pub fn borrowed<T: ColumnType>(value: &'a T) -> Self {
        Self::of::<T>(Some(Held::Borrowed(value)))
    }

    /// A NULL of type `T`.
    #[must_use]
    pub fn null<T: ColumnType>() -> Self {
        Self::of::<T>(None)
    }

    fn of<T: ColumnType>(value: Option<Held<'a>>) -> Self {
        Self {
            id: TypeId::of::<T>(),
            bind_sql: T::bind_sql,
            value,
        }
    }

    /// Return whether this is NULL.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.value.is_none()
    }

    pub(super) fn into_owned(self) -> CustomValue<'static> {
        CustomValue {
            id: self.id,
            bind_sql: self.bind_sql,
            value: self.value.map(|value| match value {
                Held::Borrowed(value) => Held::Owned(value.to_shared()),
                Held::Owned(value) => Held::Owned(value),
                Held::Encoded(value) => Held::Encoded(value),
            }),
        }
    }

    pub(super) fn bind_sql(&self, driver: Driver, parameter: &str) -> Result<String> {
        let sql = (self.bind_sql)(driver, parameter)?;
        if sql.matches(parameter).count() != 1 {
            return Err(crate::error::fail(format!(
                "`bind_sql` must return SQL with `{parameter}` exactly once, but returned `{sql}`"
            )));
        }
        Ok(sql)
    }

    /// Encode the value for `driver`.
    pub(super) fn encode(&mut self, driver: Driver) -> Result<()> {
        if let Some(value) = self.value.as_ref().and_then(Held::get) {
            self.value = Some(Held::Encoded(value.encode(driver)?));
        }
        Ok(())
    }

    /// The value that [`encode`](Self::encode) encoded, or `None` for NULL.
    pub(super) const fn encoded(&self) -> Option<&EncodedColumn> {
        match &self.value {
            Some(Held::Encoded(value)) => Some(value),
            _ => None,
        }
    }
}

impl fmt::Debug for CustomValue<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.value {
            Some(Held::Borrowed(value)) => value.fmt(formatter),
            Some(Held::Owned(value)) => value.fmt(formatter),
            Some(Held::Encoded(value)) => value.fmt(formatter),
            None => formatter.write_str("NULL"),
        }
    }
}

/// Equal when both hold equal values of the same type, or both are NULLs of the same type.
impl PartialEq for CustomValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && match (&self.value, &other.value) {
                (Some(Held::Encoded(left)), Some(Held::Encoded(right))) => left == right,
                (Some(left), Some(right)) => match (left.get(), right.get()) {
                    (Some(left), Some(right)) => left.same(right),
                    _ => false,
                },
                (None, None) => true,
                _ => false,
            }
    }
}
