use base64::{Engine as _, display::Base64Display, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    ops::{Deref, DerefMut},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewPanel {
    Activity,
    Habit,
    Genres,
    Tracks,
    Artists,
    History,
}

impl OverviewPanel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Activity => "Echo activity",
            Self::Habit => "Listening habit",
            Self::Genres => "Genre spread",
            Self::Tracks => "Top tracks",
            Self::Artists => "Top artists",
            Self::History => "Echo history",
        }
    }

    pub fn ordered(preferred: &[Self]) -> Vec<Self> {
        use OverviewPanel::*;
        let mut order = Vec::with_capacity(6);
        for panel in preferred
            .iter()
            .copied()
            .chain([Activity, Habit, Genres, Tracks, Artists, History])
        {
            if !order.contains(&panel) {
                order.push(panel);
            }
        }
        order
    }
}

// The writer holds immutable snapshots while edits copy only the collections they change.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Shared<T>(Arc<T>);

impl<T> Shared<T> {
    pub fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a, T> IntoIterator for &'a Shared<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.as_ref().into_iter()
    }
}

#[derive(Clone, Default)]
pub struct ProfileImageBytes(Arc<[u8]>);

impl ProfileImageBytes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bytes(&self) -> Arc<[u8]> {
        self.0.clone()
    }
}

impl From<Vec<u8>> for ProfileImageBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes.into())
    }
}

impl From<Arc<[u8]>> for ProfileImageBytes {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(bytes)
    }
}

impl Serialize for ProfileImageBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&Base64Display::new(&self.0, &STANDARD))
    }
}

impl<'de> Deserialize<'de> for ProfileImageBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ImageVisitor;

        impl<'de> serde::de::Visitor<'de> for ImageVisitor {
            type Value = ProfileImageBytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("base64 image data or a byte array")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                STANDARD.decode(value).map(Into::into).map_err(E::custom)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(bytes.into())
            }
        }

        deserializer.deserialize_any(ImageVisitor)
    }
}
