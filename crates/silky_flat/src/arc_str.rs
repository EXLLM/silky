//! 廉价可克隆的字符串：静态字面量或共享的 Arc<str>

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::Arc;

#[derive(Clone)]
enum Repr {
    Static(&'static str),
    Arc(Arc<str>),
}

#[derive(Clone)]
pub struct Str(Repr);

impl Str {
    pub const fn new_static(s: &'static str) -> Self {
        Self(Repr::Static(s))
    }

    pub fn new(s: impl Into<Arc<str>>) -> Self {
        Self(Repr::Arc(s.into()))
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Repr::Static(s) => s,
            Repr::Arc(s) => s,
        }
    }
}

impl Default for Str {
    fn default() -> Self {
        Self::new_static("")
    }
}

impl Deref for Str {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Str {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for Str {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl PartialEq for Str {
    fn eq(&self, o: &Self) -> bool {
        self.as_str() == o.as_str()
    }
}
impl Eq for Str {}
impl PartialEq<str> for Str {
    fn eq(&self, o: &str) -> bool {
        self.as_str() == o
    }
}
impl PartialEq<&str> for Str {
    fn eq(&self, o: &&str) -> bool {
        self.as_str() == *o
    }
}
impl PartialEq<String> for Str {
    fn eq(&self, o: &String) -> bool {
        self.as_str() == o.as_str()
    }
}
impl PartialOrd for Str {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Str {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(o.as_str())
    }
}
impl Hash for Str {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl From<&'static str> for Str {
    fn from(s: &'static str) -> Self {
        Self::new_static(s)
    }
}
impl From<String> for Str {
    fn from(s: String) -> Self {
        Self(Repr::Arc(s.into()))
    }
}
impl From<&String> for Str {
    fn from(s: &String) -> Self {
        Self(Repr::Arc(s.as_str().into()))
    }
}
impl From<Arc<str>> for Str {
    fn from(s: Arc<str>) -> Self {
        Self(Repr::Arc(s))
    }
}
impl From<Cow<'static, str>> for Str {
    fn from(s: Cow<'static, str>) -> Self {
        match s {
            Cow::Borrowed(b) => Self::new_static(b),
            Cow::Owned(o) => o.into(),
        }
    }
}
impl From<&Str> for Str {
    fn from(s: &Str) -> Self {
        s.clone()
    }
}
impl From<char> for Str {
    fn from(c: char) -> Self {
        c.to_string().into()
    }
}
impl From<Str> for String {
    fn from(s: Str) -> String {
        s.as_str().to_owned()
    }
}
impl From<Str> for Arc<str> {
    fn from(s: Str) -> Arc<str> {
        match s.0 {
            Repr::Static(s) => s.into(),
            Repr::Arc(a) => a,
        }
    }
}
