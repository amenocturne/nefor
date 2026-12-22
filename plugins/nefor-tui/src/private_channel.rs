use serde::Serialize;

#[derive(Serialize)]
struct InputFrame<T> {
    input: T,
}

/// Encode one terminal input for the config socket.
pub fn encode_input(input: impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&InputFrame { input })?;
    bytes.push(b'\n');
    Ok(bytes)
}
