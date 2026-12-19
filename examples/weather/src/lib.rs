use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Rust,
    TypeScript,
}
impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum City {
    Seattle,
    Denver,
    London,
    Tokyo,
    Sydney,
}
impl City {
    pub const ALL: [Self; 5] = [
        Self::Seattle,
        Self::Denver,
        Self::London,
        Self::Tokyo,
        Self::Sydney,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Seattle => "Seattle",
            Self::Denver => "Denver",
            Self::London => "London",
            Self::Tokyo => "Tokyo",
            Self::Sydney => "Sydney",
        }
    }
    pub fn coordinates(self) -> (f32, f32) {
        match self {
            Self::Seattle => (47.61, -122.33),
            Self::Denver => (39.74, -104.99),
            Self::London => (51.51, -0.13),
            Self::Tokyo => (35.68, 139.69),
            Self::Sydney => (-33.87, 151.21),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub city: City,
    pub provider: Provider,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sky {
    Clear,
    Cloudy,
    Rain,
    Snow,
}
impl Sky {
    pub const ALL: [Self; 4] = [Self::Clear, Self::Cloudy, Self::Rain, Self::Snow];
    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::Cloudy => "Cloudy",
            Self::Rain => "Rain",
            Self::Snow => "Snow",
        }
    }
    pub fn sample(self) -> Weather {
        let (temp, feels, wind, humidity) = match self {
            Self::Clear => (22, 23, 9, 46),
            Self::Cloudy => (16, 15, 14, 68),
            Self::Rain => (12, 10, 21, 89),
            Self::Snow => (-3, -8, 18, 92),
        };
        Weather {
            sky: self,
            night: false,
            temp,
            feels,
            wind,
            humidity,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weather {
    pub sky: Sky,
    pub night: bool,
    pub temp: i16,
    pub feels: i16,
    pub wind: u16,
    pub humidity: u8,
}

#[cfg(target_arch = "wasm32")]
mod sky;
#[cfg(target_arch = "wasm32")]
mod view;
