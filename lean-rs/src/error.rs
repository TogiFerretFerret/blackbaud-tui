use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub line: Option<usize>,
    pub content: Option<String>,
    pub message: String,
}

impl Error {
    #[inline]
    pub fn custom_msg(msg: impl Into<String>) -> Self {
        Self {
            line: None,
            content: None,
            message: msg.into(),
        }
    }

    #[inline]
    pub fn parse_err(line_idx: usize, content: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            line: Some(line_idx + 1),
            content: Some(content.into()),
            message: msg.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.line, &self.content) {
            (Some(line), Some(content)) => {
                write!(f, "Line {}: {} -> \"{}\"", line, self.message, content)
            }
            _ => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for Error {}

impl serde::ser::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::custom_msg(msg.to_string())
    }
}

impl serde::de::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::custom_msg(msg.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
