//! root.rs 的测试。

use super::resume_point;

#[test]
    fn resume_starts_after_a_nearby_pause() {
        assert_eq!(resume_point("abc", 0.0), (0.0, "abc"));
        let text = "第一句话说完了。第二句话接着说下去";
        let (base, rest) = resume_point(text, 0.6);
        assert_eq!(rest, "第二句话接着说下去", "退回到句号后面");
        assert!((base - 8.0 / 17.0).abs() < 1e-4);
        // 附近没有停顿：就从那个字开始
        let (_, rest) = resume_point("一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十", 0.9);
        assert_eq!(rest.chars().count(), 3);
    }
