//! Column types that an application defines, on each database.

use std::borrow::Cow;

use crate::support::on_each_database;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, ColumnType, Driver, EncodedColumn, RawColumn, col};
use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use serde::Serialize;

/// A point, which PostgreSQL, MySQL, and MariaDB each store in their own type and format. SQLite
/// has no such type, so it stores text.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Position {
    x: f64,
    y: f64,
}

impl Position {
    const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

fn float(bytes: &[u8], at: usize) -> laravel::Result<[u8; 8]> {
    let bytes = bytes
        .get(at..at + 8)
        .ok_or_else(|| laravel::Error::msg("a point is too short"))?;
    Ok(bytes.try_into()?)
}

#[db::column_type]
impl ColumnType for Position {
    fn sql_type(driver: Driver) -> laravel::Result<Cow<'static, str>> {
        Ok(match driver {
            Driver::Sqlite => "text".into(),
            _ => "point".into(),
        })
    }

    fn encode(&self, driver: Driver) -> laravel::Result<EncodedColumn> {
        if !self.x.is_finite() || !self.y.is_finite() {
            return Err(laravel::Error::msg("a point needs finite coordinates"));
        }
        Ok(match driver {
            Driver::Postgres => EncodedColumn::Binary([self.x.to_be_bytes(), self.y.to_be_bytes()].concat()),
            Driver::MySql | Driver::MariaDb => EncodedColumn::Text(format!("POINT({} {})", self.x, self.y)),
            Driver::Sqlite => EncodedColumn::Text(format!("{},{}", self.x, self.y)),
        })
    }

    fn decode(column: RawColumn<'_>) -> laravel::Result<Self> {
        let bytes = column.bytes();
        match (column.driver(), column.type_name()) {
            (Driver::Postgres, "point") => Ok(Self::new(
                f64::from_be_bytes(float(bytes, 0)?),
                f64::from_be_bytes(float(bytes, 8)?),
            )),
            // A four-byte SRID, then well-known binary: the byte order, the type, and the coordinates.
            (Driver::MySql | Driver::MariaDb, "geometry") => Ok(Self::new(
                f64::from_le_bytes(float(bytes, 9)?),
                f64::from_le_bytes(float(bytes, 17)?),
            )),
            (Driver::Sqlite, "text") => {
                let (x, y) = std::str::from_utf8(bytes)?
                    .split_once(',')
                    .ok_or_else(|| laravel::Error::msg("a point needs two coordinates"))?;
                Ok(Self::new(x.parse()?, y.parse()?))
            }
            (driver, other) => Err(laravel::Error::msg(format!("`{other}` on {driver} isn't a point"))),
        }
    }

    fn bind_sql(driver: Driver, parameter: &str) -> laravel::Result<String> {
        Ok(match driver {
            Driver::Postgres => format!("{parameter}::point"),
            Driver::MySql | Driver::MariaDb => format!("st_geomfromtext({parameter})"),
            Driver::Sqlite => parameter.to_owned(),
        })
    }
}

#[model]
pub struct Shop {
    pub id: i64,
    pub name: String,
    pub position: Option<Position>,
}

fn app(connection: ConnectionConfig) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .create()
}

async fn create_shops() -> laravel::Result<()> {
    db::default_connection()?
        .schema()
        .create("shops", |table| {
            table.id();
            table.string("name");
            table.custom::<Position>("position").nullable();
        })
        .await
}

async fn models_store_and_read_custom_types(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_shops().await?;
        let position = Position::new(5.25, -51.5);

        let mut shop = create!(Shop {
            name: "North",
            position: Some(position.clone())
        })
        .await?;
        create!(Shop {
            name: "Closed",
            position: None
        })
        .await?;
        assert_eq!(shop.position, Some(position));
        assert_eq!(
            Shop::query().order_by(Shop::id).pluck(Shop::position).await?,
            [shop.position.clone(), None]
        );

        update!(shop {
            position: Some(Position::new(1.0, 2.0))
        })
        .await?;
        assert_eq!(
            Shop::find(shop.id).await?.unwrap().position,
            Some(Position::new(1.0, 2.0))
        );
        update!(shop { position: None }).await?;
        assert_eq!(Shop::query().filter(Shop::position.is_null()).count().await?, 2);

        Ok(())
    })
    .await
}

async fn queries_bind_and_read_custom_types(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_shops().await?;
        let position = Position::new(3.0, 4.0);
        let closed: Option<Position> = None;

        db::query!("insert into shops (name, position) values ('North', {position}), ('Closed', {closed})")
            .insert()
            .await?;
        db::table("shops")
            .insert(db::values! { "name": "East", "position": &position })
            .await?;

        let rows: Vec<(String, Option<Position>)> = db::query!("select name, position from shops order by id")
            .select_as()
            .await?;
        assert_eq!(
            rows,
            [
                ("North".to_owned(), Some(position.clone())),
                ("Closed".to_owned(), None),
                ("East".to_owned(), Some(position.clone())),
            ]
        );

        let row = db::query!("select position from shops order by id")
            .select_one()
            .await?
            .unwrap();
        assert!(!row.raw("position")?.bytes().is_empty());
        let error = row.try_get::<i64>("position").unwrap_err();
        assert!(format!("{error:#}").contains("position"), "{error:#}");

        Ok(())
    })
    .await
}

async fn a_value_that_fails_to_encode_fails_its_query(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_shops().await?;

        let error = create!(Shop {
            name: "Nowhere",
            position: Some(Position::new(f64::NAN, 0.0))
        })
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("a point needs finite coordinates"),
            "{error:#}"
        );
        assert_eq!(Shop::query().count().await?, 0);

        Ok(())
    })
    .await
}

async fn raw_columns_keep_their_modifiers(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        db::default_connection()?
            .schema()
            .create("codes", |table| {
                table.id();
                table.raw_column("code", "char(3)").nullable().unique();
            })
            .await?;
        db::table("codes").insert(db::values! { "code": "abc" }).await?;

        assert_eq!(
            db::table("codes").value::<Option<String>>("code").await?,
            Some(Some("abc".to_owned()))
        );
        assert!(db::table("codes").insert(db::values! { "code": "abc" }).await.is_err());

        Ok(())
    })
    .await
}

on_each_database! {
    models_store_and_read_custom_types => "column_types_models",
    queries_bind_and_read_custom_types => "column_types_queries",
    a_value_that_fails_to_encode_fails_its_query => "column_types_errors",
    raw_columns_keep_their_modifiers => "column_types_raw",
}

/// Types that run on one database, in queries with joins, subqueries, and aggregates.
#[cfg(feature = "database-postgres")]
mod network {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Serialize)]
    pub struct Network(pub String);

    #[db::column_type]
    impl ColumnType for Network {
        fn sql_type(driver: Driver) -> laravel::Result<Cow<'static, str>> {
            match driver {
                Driver::Postgres => Ok("cidr".into()),
                _ => Err(laravel::Error::msg(format!("`cidr` columns don't run on {driver}"))),
            }
        }

        fn encode(&self, _: Driver) -> laravel::Result<EncodedColumn> {
            Ok(EncodedColumn::Text(self.0.clone()))
        }

        fn decode(column: RawColumn<'_>) -> laravel::Result<Self> {
            // The family, the prefix length, a flag, the address length, and the address.
            match column.bytes() {
                [_, prefix, _, 4, a, b, c, d] => Ok(Self(format!("{a}.{b}.{c}.{d}/{prefix}"))),
                _ => Err(laravel::Error::msg("only IPv4 networks decode")),
            }
        }
    }

    #[model]
    pub struct Site {
        pub id: i64,
        pub name: String,
        pub network: Network,
    }

    #[model]
    pub struct Visit {
        pub id: i64,
        pub source: Network,
    }

    fn contains(outer: impl db::IntoExpr, inner: impl db::IntoExpr) -> db::Raw {
        let (outer, inner) = (outer.into_expr(), inner.into_expr());
        db::raw!("{outer} >>= {inner}")
    }

    fn network(text: &str) -> Network {
        Network(text.to_owned())
    }

    async fn create_tables() -> laravel::Result<()> {
        let connection = db::default_connection()?;
        connection
            .schema()
            .create("sites", |table| {
                table.id();
                table.string("name");
                table.custom::<Network>("network");
            })
            .await?;
        connection
            .schema()
            .create("visits", |table| {
                table.id();
                table.custom::<Network>("source");
            })
            .await?;
        for (name, range) in [
            ("Office", "10.0.0.0/8"),
            ("Lab", "10.1.0.0/16"),
            ("Home", "192.168.0.0/16"),
        ] {
            create!(Site {
                name,
                network: network(range)
            })
            .await?;
        }
        for source in ["10.1.2.3/32", "10.9.9.9/32", "192.168.1.1/32", "172.16.0.1/32"] {
            create!(Visit {
                source: network(source)
            })
            .await?;
        }

        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires LARAVEL_TEST_POSTGRES_URL pointing to a disposable database"]
    async fn custom_types_run_in_joins_subqueries_and_aggregates() -> laravel::Result<()> {
        let url = std::env::var("LARAVEL_TEST_POSTGRES_URL")?;
        let connection = crate::support::fresh_database(&url, "column_types_shapes").await?;
        app(connection)
            .scope(async || {
                create_tables().await?;

                // A join on a function of both tables' columns, grouped, with an aggregate of the type.
                let totals: Vec<(String, i64, Network)> = db::table("sites")
                    .join("visits", contains(Site::network, Visit::source))
                    .filter(contains(network("0.0.0.0/0"), Visit::source))
                    .group_by([Site::name])
                    .having(col("visits.id").count().gt(0))
                    .order_by(Site::name)
                    .select((
                        Site::name,
                        Visit::id.count(),
                        db::raw!("max(visits.source::inet)::cidr").alias("last"),
                    ))
                    .get()
                    .await?;
                assert_eq!(
                    totals,
                    [
                        ("Home".to_owned(), 1, network("192.168.1.1/32")),
                        ("Lab".to_owned(), 1, network("10.1.2.3/32")),
                        ("Office".to_owned(), 2, network("10.9.9.9/32")),
                    ]
                );

                // A correlated subquery that `exists` runs, beside a bound value of the type.
                let quiet = Visit::query()
                    .filter(!db::exists(
                        db::table("sites").filter(contains(Site::network, Visit::source)),
                    ))
                    .filter(Visit::source.ne(network("10.0.0.1/32")))
                    .pluck(Visit::source)
                    .await?;
                assert_eq!(quiet, [network("172.16.0.1/32")]);

                // `in` with a list of the type, and with a subquery that selects it.
                let listed = Visit::source.is_in([network("10.1.2.3/32"), network("10.9.9.9/32")]);
                let same = Visit::query().filter(listed).select_column(Visit::source);
                assert_eq!(Visit::query().filter(Visit::source.is_in(same)).count().await?, 2);

                // A scalar subquery inside raw SQL.
                let lab = Site::query().filter(Site::name.eq("Lab")).select_column(Site::network);
                assert_eq!(
                    Visit::query()
                        .filter(contains(lab, Visit::source))
                        .pluck(Visit::id)
                        .await?,
                    [1]
                );

                Ok(())
            })
            .await
    }

    /// A type that PostgreSQL reads only from text.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Grant(&'static str);

    #[db::column_type]
    impl ColumnType for Grant {
        fn sql_type(_: Driver) -> laravel::Result<Cow<'static, str>> {
            Ok("aclitem".into())
        }

        fn encode(&self, _: Driver) -> laravel::Result<EncodedColumn> {
            Ok(EncodedColumn::Text(self.0.to_owned()))
        }

        fn decode(_: RawColumn<'_>) -> laravel::Result<Self> {
            Err(laravel::Error::msg("PostgreSQL can't send an `aclitem`"))
        }
    }

    #[tokio::test]
    #[ignore = "requires LARAVEL_TEST_POSTGRES_URL pointing to a disposable database"]
    async fn a_type_without_a_binary_form_binds_values_and_nulls() -> laravel::Result<()> {
        let connection = ConnectionConfig::new(std::env::var("LARAVEL_TEST_POSTGRES_URL")?);
        app(connection)
            .scope(async || {
                let (grant, none) = (Grant("=r/postgres"), None::<Grant>);
                let bound: Option<(String, bool)> = db::query!("select {grant}::text, {none} is null")
                    .select_one_as()
                    .await?;
                assert_eq!(bound, Some(("=r/postgres".to_owned(), true)));

                Ok(())
            })
            .await
    }

    #[tokio::test]
    async fn a_type_without_a_column_on_the_database_says_so() -> laravel::Result<()> {
        app(ConnectionConfig::new("sqlite::memory:"))
            .scope(async || {
                let connection = db::default_connection()?;
                let schema = connection.schema();
                let error = schema.create("sites", |table| {
                    table.custom::<Network>("network");
                });
                let error = error.await.unwrap_err();
                assert!(
                    format!("{error:#}").contains("`cidr` columns don't run on SQLite"),
                    "{error:#}"
                );

                let network = network("10.0.0.0/8");
                let error = db::query!("select {network}").select().await.unwrap_err();
                assert!(
                    format!("{error:#}").contains("`cidr` columns don't run on SQLite"),
                    "{error:#}"
                );

                Ok(())
            })
            .await
    }
}
