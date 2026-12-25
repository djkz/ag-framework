//! Observe a single input perturbation on synthetic data. Keep paths and
//! types only. Equal outputs in one pair never establish independence.
use super::{Codec, Draft, verify};
use serde::Serialize;
use serde_json::Value;
use std::any::type_name;

#[derive(Serialize)]
pub struct Trace {
    input: String,
    codec: &'static str,
    examples: usize,
    output: &'static str,
    observed: Vec<String>,
    consumer: &'static str,
    output_schema: String,
    consumer_schema: String,
}

impl Trace {
    /// Run the same feature twice with only the typed field changed. Reject
    /// drift in other command inputs and a disconnected required consumer.
    pub fn measure<T, I, O, V>(
        samples: [&str; 2],
        run: impl Fn(Draft<T>) -> Result<(I, O), String>,
        consumer: fn(&O) -> V,
    ) -> Result<Self, String>
    where
        T: Codec + Serialize + 'static,
        I: Serialize,
        O: Serialize + schemars::JsonSchema,
        V: Eq + schemars::JsonSchema,
    {
        verify::<T>()?;
        let observe = |raw| {
            let value = Draft::<T>::read(raw).emit().ok_or("Invalid trace sample")?;
            let (input, output) = run(Draft::read(raw))?;
            let saved = serde_json::to_value(input).map_err(|e| e.to_string())?;
            let result = serde_json::to_value(&output).map_err(|e| e.to_string())?;
            Ok::<_, String>((
                serde_json::to_value(value).map_err(|e| e.to_string())?,
                saved,
                result,
                consumer(&output),
            ))
        };
        let (left, a, x, first) = observe(samples[0])?;
        let (right, b, y, second) = observe(samples[1])?;
        let mut inputs = Vec::new();
        differences(&a, &b, "", &mut inputs);
        let [input] = inputs.as_slice() else {
            return Err(format!(
                "Expected one changed command property, observed {inputs:?}"
            ));
        };
        if a.pointer(input) != Some(&left) || b.pointer(input) != Some(&right) {
            return Err(format!(
                "{input} differs from the decoded {}",
                type_name::<T>()
            ));
        }
        let mut observed = Vec::new();
        differences(&x, &y, "", &mut observed);
        if first == second || observed.is_empty() {
            return Err(format!(
                "{input} did not change the expected {} consumer",
                type_name::<V>()
            ));
        }
        Ok(Self {
            input: input.clone(),
            codec: type_name::<T>(),
            examples: T::EXAMPLES.len(),
            output: type_name::<O>(),
            observed,
            consumer: type_name::<V>(),
            output_schema: O::schema_name().into_owned(),
            consumer_schema: V::schema_name().into_owned(),
        })
    }
}

fn differences(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) if x.keys().eq(y.keys()) => {
            for (name, left) in x {
                let key = name.replace('~', "~0").replace('/', "~1");
                differences(left, &y[name], &format!("{path}/{key}"), out);
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (left, right)) in x.iter().zip(y).enumerate() {
                differences(left, right, &format!("{path}/{i}"), out);
            }
        }
        _ if a != b => out.push(path.to_owned()),
        _ => (),
    }
}
