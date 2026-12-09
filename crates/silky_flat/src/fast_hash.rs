//! 每帧要查很多次的表用的哈希：比默认的 SipHash 快几倍。种子每个进程随机，模型回复里的内容构造不出专门的碰撞

use std::collections::HashMap;

pub(crate) type FastMap<K, V> = HashMap<K, V, foldhash::fast::RandomState>;
