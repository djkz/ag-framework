//! One resource server per process. Only short database work leases a client.
//! LISTEN requires a dedicated session, never a pool slot.
use super::Error;
use deadpool_postgres::{Client, Manager, Pool};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use std::{env, sync::LazyLock, time::Duration};
use tokio_postgres::{
    Config,
    config::{Host, SslMode},
};
use tokio_postgres_rustls::MakeRustlsConnect;

// Build lazily so finite Oracle checks have no database dependency.
static DATABASE: LazyLock<Result<Database, String>> =
    LazyLock::new(|| build().map_err(|e| e.to_string()));

pub(super) struct Database {
    pub config: Config,
    pub tls: MakeRustlsConnect,
    pool: Pool,
}

pub(super) fn database() -> Result<&'static Database, Error> {
    DATABASE.as_ref().map_err(|e| e.as_str().into())
}

// Keep the driver's own parsing of credentials, hosts and options. It knows
// sslmode=require, while verification and the trust store belong to rustls.
fn settings(url: &str, mut ca: Option<String>) -> Result<(Config, Option<String>), Error> {
    let mut base = url.to_owned();
    if (url.starts_with("postgresql://") || url.starts_with("postgres://"))
        && let Some((prefix, query)) = url.split_once('?')
    {
        let mut options = Vec::new();
        let mut mode = false;
        for option in query.split('&').filter(|v| !v.is_empty()) {
            let (key, value) = form_urlencoded::parse(option.as_bytes())
                .next()
                .ok_or("Empty connection option")?;
            match &*key {
                "sslrootcert" => {
                    if ca.replace(value.into_owned()).is_some() {
                        return Err("Specify only one Postgres trust store".into());
                    }
                }
                "sslmode" => {
                    if mode {
                        return Err("Duplicate sslmode".into());
                    }
                    mode = true;
                    options.push(if value == "verify-full" {
                        "sslmode=require"
                    } else {
                        option
                    });
                }
                _ => options.push(option),
            }
        }
        base = prefix.to_owned();
        if !options.is_empty() {
            base.push('?');
            base.push_str(&options.join("&"))
        }
    }
    let mut config: Config = base.parse().map_err(|_| "Invalid C1_DATABASE")?;
    let local = config.get_hosts().iter().all(|h| match h {
        Host::Tcp(name) => {
            name == "localhost"
                || name
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        #[cfg(unix)]
        Host::Unix(_) => true,
    }) && config.get_hostaddrs().iter().all(|ip| ip.is_loopback());
    if !local || ca.is_some() || config.get_ssl_mode() == SslMode::Require {
        if config.get_ssl_mode() == SslMode::Disable {
            return Err("Plaintext is only available for local Postgres without a CA".into());
        }
        if config.get_hosts().is_empty()
            || !config
                .get_hosts()
                .iter()
                .all(|h| matches!(h,Host::Tcp(name) if !name.is_empty()))
        {
            return Err("TLS requires a Postgres host".into());
        }
        config.ssl_mode(SslMode::Require);
    } else {
        config.ssl_mode(SslMode::Disable);
    }
    Ok((config, ca))
}

fn connector(config: &Config, ca: Option<String>) -> Result<MakeRustlsConnect, Error> {
    let mut roots = RootCertStore::empty();
    if config.get_ssl_mode() == SslMode::Require {
        if let Some(path) = ca.filter(|p| p != "system") {
            for cert in CertificateDer::pem_file_iter(path)? {
                roots.add(cert?)?;
            }
        } else {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
        if roots.is_empty() {
            return Err("No trusted Postgres certificates".into());
        }
    }
    let tls =
        ClientConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(MakeRustlsConnect::new(tls))
}

fn build() -> Result<Database, Error> {
    let size = match env::var("C1_PG_POOL_SIZE") {
        Ok(s) => s
            .parse::<std::num::NonZeroU16>()
            .map_err(|_| "C1_PG_POOL_SIZE must be a positive integer")?
            .get() as usize,
        Err(env::VarError::NotPresent) => 20,
        Err(e) => return Err(e.into()),
    };
    let ca = env::var_os("C1_PG_CA_FILE")
        .map(|path| path.into_string().map_err(|_| "Invalid CA path"))
        .transpose()?;
    let (config, ca) = settings(&env::var("C1_DATABASE")?, ca)?;
    let tls = connector(&config, ca)?;
    let pool = Pool::builder(Manager::new(config.clone(), tls.clone()))
        .max_size(size)
        .build()?;
    Ok(Database { config, tls, pool })
}

pub(super) async fn connect() -> Result<Client, Error> {
    let pool = &database()?.pool;
    // Includes queueing and connection creation. Never cancel a commit on this timer.
    Ok(tokio::time::timeout(Duration::from_secs(5), pool.get())
        .await
        .map_err(|_| "Postgres checkout timed out")??)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_fixture_and_remote_transport_are_distinct() {
        let mode = |url| settings(url, None).map(|(c, _)| c.get_ssl_mode());
        assert_eq!(
            mode("postgres://127.0.0.1:5561/test").unwrap(),
            SslMode::Disable
        );
        assert_eq!(
            mode("postgres://localhost:5432/test?sslmode=verify-full").unwrap(),
            SslMode::Require
        );
        assert_eq!(
            mode("postgres://db.example.test/test").unwrap(),
            SslMode::Require
        );
        assert!(mode("postgres://db.example.test/test?sslmode=disable").is_err());
        assert!(mode("postgres://localhost/test?sslmode=require&sslmode=disable").is_err());
        assert!(mode("host=localhost hostaddr=192.0.2.10 sslmode=disable").is_err());
        let (c, ca) = settings(
            "postgresql://localhost/test?sslrootcert=a%20b.pem&options=-csearch_path%3Dsample",
            None,
        )
        .unwrap();
        assert_eq!(c.get_ssl_mode(), SslMode::Require);
        assert_eq!(c.get_options(), Some("-csearch_path=sample"));
        assert_eq!(ca.as_deref(), Some("a b.pem"));
    }
}
