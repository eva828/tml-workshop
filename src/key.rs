/// ドット区切りのローカライズキーを分解したもの。
#[derive(Debug, Clone)]
pub struct KeyParts {
    /// ドットで分割した各セグメント。
    pub segments: Vec<String>,
}

impl KeyParts {
    /// キー文字列をドットで分割する。
    pub fn parse(full_key: &str) -> Self {
        KeyParts {
            segments: full_key.split('.').map(String::from).collect(),
        }
    }
}
