// Provider selection ends here. Both transports must pass the same decoder.
use serde::{Deserialize, Serialize};
use std::time::Duration;
use weather::{Provider, Query, Sky, Weather};

#[derive(Serialize)]
struct Request {
    url: String,
}
#[derive(Deserialize)]
struct Response {
    latitude: f32,
    longitude: f32,
    current: Current,
}
#[derive(Deserialize)]
struct Current {
    temperature_2m: f32,
    apparent_temperature: f32,
    wind_speed_10m: f32,
    relative_humidity_2m: u8,
    weather_code: u8,
    is_day: u8,
}
impl Current {
    fn decode(self) -> Option<Weather> {
        if self.relative_humidity_2m > 100
            || self.is_day > 1
            || !(-120.0..=80.0).contains(&self.temperature_2m)
            || !(-180.0..=130.0).contains(&self.apparent_temperature)
            || !(0.0..=500.0).contains(&self.wind_speed_10m)
        {
            return None;
        }
        let sky = match self.weather_code {
            0 | 1 => Sky::Clear,
            2 | 3 | 45 | 48 => Sky::Cloudy,
            51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 80..=82 | 95 | 96 | 99 => Sky::Rain,
            71 | 73 | 75 | 77 | 85 | 86 => Sky::Snow,
            _ => return None,
        };
        Some(Weather {
            sky,
            night: self.is_day == 0,
            temp: self.temperature_2m.round() as i16,
            feels: self.apparent_temperature.round() as i16,
            wind: self.wind_speed_10m.round() as u16,
            humidity: self.relative_humidity_2m,
        })
    }
}

const LIMIT: Duration = Duration::from_secs(8);
fn native(request: Request) -> Option<Response> {
    let mut response = ureq::get(request.url)
        .config()
        .timeout_global(Some(LIMIT))
        .max_redirects(0)
        .build()
        .call()
        .ok()?;
    if response.status() != 200 {
        return None;
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(65536)
        .read_to_vec()
        .ok()?;
    serde_json::from_slice(&body).ok()
}

pub async fn read(query: Query) -> Option<Weather> {
    let (lat, lon) = query.city.coordinates();
    let base = match std::env::var("WEATHER_TEST_PORT") {
        Ok(port) => format!("http://127.0.0.1:{}", port.parse::<u16>().ok()?),
        Err(_) => "https://api.open-meteo.com".into(),
    };
    let request = Request {
        url: format!(
            "{base}/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day"
        ),
    };
    let response: Response = match query.provider {
        Provider::Rust => tokio::task::spawn_blocking(move || native(request))
            .await
            .ok()??,
        Provider::TypeScript => c1_connect::bun(include_str!("provider.ts"), request, LIMIT)
            .await
            .ok()?,
    };
    // Open-Meteo returns a nearby grid cell.
    if (response.latitude - lat).abs() > 0.3 || (response.longitude - lon).abs() > 0.3 {
        return None;
    }
    response.current.decode()
}
