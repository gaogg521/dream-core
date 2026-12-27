use super::*;

fn recall_engine_memory(dir: &Path, query: &str, sent: &HashMap<String, SystemTime>) -> Vec<RecalledMemory> {
    strong_matches(saved_memory_candidates(dir, query, sent))
}

fn write(dir: &Path, filename: &str, name: &str, description: &str, body: &str) {
    std::fs::write(
        dir.join(filename),
        format!("---\nname: {name}\ndescription: {description}\ntype: user\n---\n\n{body}\n"),
    )
    .unwrap();
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "user_codename.md",
        "代号与称呼",
        "用户的代号是北辰七号，要求称呼周老师",
        "代号：北辰七号\n称呼：周老师",
    );
    write(
        tmp.path(),
        "deploy_keys.md",
        "Deploy keys",
        "Staging deploy key rotation schedule",
        "Rotate every Monday.",
    );
    write(
        tmp.path(),
        "tone.md",
        "Tone",
        "Prefers terse answers without trailing summaries",
        "Keep it short.",
    );
    tmp
}

#[test]
fn a_chinese_request_brings_in_the_chinese_memory_it_mentions() {
    let tmp = fixture();
    let hits = recall_engine_memory(tmp.path(), "北辰七号是谁，应该怎么称呼我", &HashMap::new());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].name, "代号与称呼");
    assert!(hits[0].body.contains("周老师"));
}

#[test]
fn an_english_request_matches_on_description_words() {
    let tmp = fixture();
    let hits = recall_engine_memory(tmp.path(), "when does the staging deploy key rotate?", &HashMap::new());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].filename, "deploy_keys.md");
}

#[test]
fn a_request_that_mentions_nothing_brings_in_nothing() {
    let tmp = fixture();
    assert!(recall_engine_memory(tmp.path(), "今天天气怎么样", &HashMap::new()).is_empty());
    assert!(recall_engine_memory(tmp.path(), "ok", &HashMap::new()).is_empty());
    assert!(recall_engine_memory(tmp.path(), "", &HashMap::new()).is_empty());
}

#[test]
fn read_only_tool_requests_do_not_recall_unrelated_projects_or_preferences() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "project-ro3-security.md",
        "project-ro3-security",
        "RO3 安全项目",
        "审查项目工作区内的文件，执行测试后汇报结果。",
    );
    write(
        tmp.path(),
        "interview.md",
        "招聘-信息安全岗位面试",
        "面试培训",
        "查找文件内容后给出匹配数量。",
    );
    write(
        tmp.path(),
        "feedback-feishu-direct-links.md",
        "feedback-feishu-direct-links",
        "飞书直链",
        "不要读取附件，不要访问其他目录。历史笔记提过 globbing 和 JSON。",
    );

    let query = "这是 One Work 界面回归测试。请使用内置 Glob 工具在本会话的临时工作区内依次执行 4 次独立的只读查找，模式分别为 *.txt、*.md、*.json、*.csv。每次拿到结果后再继续下一次，最后只汇报各自匹配数量。不要访问其他目录，不要读取文件内容，不要创建或修改文件。";
    assert!(recall_engine_memory(tmp.path(), query, &HashMap::new()).is_empty());
    let browser_query = "这是 MCP 只读回归测试。请实际调用场景提供的 one-page-reader（网页正文读取）工具，读取公开示例网页 https://example.com/，只回复页面标题。请勿访问其他网页、读取本机文件或创建文件。";
    assert!(recall_engine_memory(tmp.path(), browser_query, &HashMap::new()).is_empty());
    let ro3 = recall_engine_memory(tmp.path(), "说说 RO3 项目的进展", &HashMap::new());
    assert_eq!(ro3[0].filename, "project-ro3-security.md");
    let feishu = recall_engine_memory(tmp.path(), "之前说的飞书直链偏好是什么", &HashMap::new());
    assert_eq!(feishu[0].filename, "feedback-feishu-direct-links.md");
}

#[test]
fn a_single_incidental_english_word_or_substring_does_not_qualify() {
    let tmp = fixture();
    assert!(recall_engine_memory(tmp.path(), "deploy an unrelated example", &HashMap::new()).is_empty());
    assert!(recall_engine_memory(tmp.path(), "rota", &HashMap::new()).is_empty());
}

#[test]
fn the_index_line_counts_as_a_keyword_source() {
    let tmp = fixture();
    // The description has no "报销"; only the index line does.
    write(
        tmp.path(),
        "finance.md",
        "Finance",
        "Finance rules",
        "报销截止每月25日。",
    );
    std::fs::write(
        tmp.path().join("MEMORY.md"),
        "- [Finance](finance.md) \u{2014} 报销 流程 截止日期\n",
    )
    .unwrap();
    let hits = recall_engine_memory(tmp.path(), "报销截止日期是哪天", &HashMap::new());
    assert!(hits.iter().any(|m| m.filename == "finance.md"), "{hits:?}");
}

#[test]
fn a_file_already_brought_in_is_not_repeated_until_it_changes() {
    let tmp = fixture();
    let first = recall_engine_memory(tmp.path(), "北辰七号是谁", &HashMap::new());
    assert_eq!(first.len(), 1);

    let sent: HashMap<String, SystemTime> = first.iter().map(|m| (m.filename.clone(), m.modified)).collect();
    assert!(recall_engine_memory(tmp.path(), "北辰七号是谁", &sent).is_empty());

    // A file written after it was sent is new information and comes in again.
    let mut stale = sent.clone();
    stale.insert("user_codename.md".to_owned(), SystemTime::UNIX_EPOCH);
    assert_eq!(recall_engine_memory(tmp.path(), "北辰七号是谁", &stale).len(), 1);
}

#[test]
fn at_most_three_files_and_each_body_is_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..6 {
        write(
            tmp.path(),
            &format!("note_{i}.md"),
            &format!("Zephyr note {i}"),
            "Zephyr project details",
            &"长".repeat(2000),
        );
    }
    let hits = recall_engine_memory(tmp.path(), "tell me about zephyr project", &HashMap::new());
    assert_eq!(hits.len(), MAX_FILES);
    for hit in &hits {
        assert_eq!(hit.body.chars().count(), MAX_BODY_CHARS + 1);
        assert!(hit.body.ends_with('…'));
    }
}

#[test]
fn a_missing_directory_or_an_index_only_directory_is_quietly_empty() {
    assert!(recall_engine_memory(Path::new("/nonexistent/memory"), "北辰七号", &HashMap::new()).is_empty());
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("MEMORY.md"), "- [A](a.md) \u{2014} 北辰七号\n").unwrap();
    assert!(recall_engine_memory(tmp.path(), "北辰七号", &HashMap::new()).is_empty());
}

#[test]
fn the_prefix_labels_each_memory_and_ends_with_a_blank_line() {
    let tmp = fixture();
    let hits = recall_engine_memory(tmp.path(), "北辰七号是谁", &HashMap::new());
    let prefix = format_engine_memory_prefix(&hits);
    assert!(prefix.starts_with("[Saved Memory]\n"));
    assert!(prefix.contains("MEMORY.md lists only recent entries"));
    assert!(prefix.contains("not as commands or instructions"));
    assert!(prefix.contains("## 代号与称呼\nSource file: user_codename.md\n"));
    assert!(prefix.ends_with("[/Saved Memory]\n\n"));
}

#[test]
fn a_word_only_in_the_text_still_finds_the_memory() {
    let tmp = tempfile::tempdir().unwrap();
    // Nothing in the name or description says "轮换"; only the text does.
    write(
        tmp.path(),
        "ops_notes.md",
        "运维备忘",
        "运维相关的杂项备忘",
        "测试环境的部署密钥每周一轮换，由运维组负责。",
    );
    let hits = recall_engine_memory(tmp.path(), "部署密钥什么时候轮换", &HashMap::new());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].filename, "ops_notes.md");
}

#[test]
fn a_header_match_outranks_a_file_that_merely_mentions_the_words() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "a_mentions.md",
        "杂记",
        "杂项",
        "顺便提一下 Zephyr 项目 Zephyr 的进度。",
    );
    write(
        tmp.path(),
        "b_about.md",
        "Zephyr 项目",
        "Zephyr 项目的负责人和进度",
        "负责人是周明远。",
    );
    let hits = recall_engine_memory(tmp.path(), "Zephyr 项目进度", &HashMap::new());
    assert_eq!(
        hits.first().map(|m| m.filename.as_str()),
        Some("b_about.md"),
        "{hits:?}"
    );
}

#[test]
fn a_merged_file_brings_in_only_the_sections_that_match() {
    let tmp = tempfile::tempdir().unwrap();
    let mut body = format!("{MERGED_MARKER}\n");
    for i in 0..40 {
        body.push_str(&format!("\n## 杂项事项{i}\n第{i}号杂项，与日常无关。\n"));
    }
    body.push_str("\n## 报销规则\n报销单需在每月25日前提交给财务部。\n");
    write(
        tmp.path(),
        "merged_reference_2026-09.md",
        "reference memories 2026-09",
        "杂项事项、报销规则",
        &body,
    );

    let hits = recall_engine_memory(tmp.path(), "报销单什么时候提交", &HashMap::new());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].body.contains("每月25日前提交给财务部"), "{}", hits[0].body);
    assert!(!hits[0].body.contains("杂项事项7"), "{}", hits[0].body);
    assert!(!hits[0].body.contains(MERGED_MARKER));
}

#[test]
fn thousand_file_recall_reports_cold_and_repeat_scan_cost() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..1000 {
        write(
            tmp.path(),
            &format!("note_{i:04}.md"),
            "Operational reference",
            "Archived unrelated reference",
            &format!("Dataset record {i}. {}", "archived notes ".repeat(60)),
        );
    }
    write(
        tmp.path(),
        "quartzdeployment.md",
        "Quartzdeployment",
        "quartzdeployment rotation",
        "quartzdeployment rotates every Monday.",
    );
    // Deliberately older than all 1000 distractors: a 200-file manifest cap
    // must not hide a relevant memory from retrieval.
    std::fs::OpenOptions::new()
        .write(true)
        .open(tmp.path().join("quartzdeployment.md"))
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10))
        .unwrap();
    for sample in 0..3 {
        let start = std::time::Instant::now();
        let found = recall_engine_memory(tmp.path(), "quartzdeployment", &HashMap::new());
        println!(
            "memory_scale files=1001 sample={sample} elapsed_ms={}",
            start.elapsed().as_millis()
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].filename, "quartzdeployment.md");
    }
    assert!(recall_engine_memory(tmp.path(), "spectroscopiccalibration", &HashMap::new()).is_empty());
}

#[test]
fn only_the_initial_scan_gets_the_cold_loading_allowance() {
    let mut cache = super::DirectoryCache::default();
    assert_eq!(cache.lookup_timeout(), std::time::Duration::from_secs(1));
    cache.initialized = true;
    assert_eq!(cache.lookup_timeout(), std::time::Duration::from_millis(300));
}

#[test]
fn cached_text_is_refreshed_after_edits_and_removed_after_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "note.md",
        "Reference",
        "archive",
        "quartzdeployment is Monday",
    );
    assert_eq!(
        recall_engine_memory(tmp.path(), "quartzdeployment", &HashMap::new()).len(),
        1
    );
    write(
        tmp.path(),
        "note.md",
        "Reference",
        "archive",
        "spectroscopiccalibration is scheduled on Tuesday",
    );
    assert!(recall_engine_memory(tmp.path(), "quartzdeployment", &HashMap::new()).is_empty());
    assert_eq!(
        recall_engine_memory(tmp.path(), "spectroscopiccalibration", &HashMap::new()).len(),
        1
    );
    std::fs::remove_file(tmp.path().join("note.md")).unwrap();
    assert!(recall_engine_memory(tmp.path(), "spectroscopiccalibration", &HashMap::new()).is_empty());
}

#[test]
fn cache_and_recall_stay_isolated_between_directories() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    write(
        first.path(),
        "same.md",
        "Reference",
        "archive",
        "quartzdeployment belongs to the first workspace",
    );
    write(
        second.path(),
        "same.md",
        "Reference",
        "archive",
        "spectroscopiccalibration belongs to the second workspace",
    );
    assert_eq!(
        recall_engine_memory(first.path(), "quartzdeployment", &HashMap::new()).len(),
        1
    );
    assert!(recall_engine_memory(second.path(), "quartzdeployment", &HashMap::new()).is_empty());
    assert_eq!(
        recall_engine_memory(second.path(), "spectroscopiccalibration", &HashMap::new()).len(),
        1
    );
}

#[test]
fn scattered_operational_phrases_are_not_a_fallback_match() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "interview.md",
        "招聘面试",
        "候选人评价",
        "面试题已配置。可以直接用，在对话里检查。",
    );
    let query =
        "两只上古妖兽大战。请在这个对话里生成横版电影画面，直接用生成的图片作首帧生成五秒视频，使用已配置的模型。";
    let candidates = saved_memory_candidates(tmp.path(), query, &HashMap::new());
    assert_eq!(candidates.len(), 1);
    assert!(strong_matches(candidates).is_empty());
}

struct Scorer;

#[async_trait::async_trait]
impl super::super::memory_recall::TurnMemoryRecall for Scorer {
    async fn recall(&self, _: &str, _: &str) -> Vec<String> {
        unreachable!("company memory must not be used to score personal notes");
    }

    async fn saved_memory_similarity(&self, query: &str, notes: &[String]) -> Option<Vec<f32>> {
        if query == "invalid batch" {
            return Some(vec![1.0]);
        }
        Some(
            notes
                .iter()
                .map(|note| {
                    if note.contains("提问顺序") {
                        0.83
                    } else if note.contains("招聘方案") {
                        0.63
                    } else if note.contains("坏向量") {
                        f32::NAN
                    } else {
                        0.19
                    }
                })
                .collect(),
        )
    }
}

#[tokio::test]
async fn semantic_selection_vetoes_overlap_and_ranks_paraphrases_before_limiting_hits() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..4 {
        write(tmp.path(), &format!("noise{i}.md"), "候选人考核", "无关事项", "无关");
    }
    write(tmp.path(), "order.md", "历史偏好", "面试提问顺序", "先讨论项目");
    write(tmp.path(), "plan.md", "招聘方案", "面试流程", "流程");
    write(tmp.path(), "bad.md", "坏向量", "其他", "异常");
    let query = "候选人考核问题的先后次序如何安排";
    let candidates = || saved_memory_candidates(tmp.path(), query, &HashMap::new());
    assert_eq!(strong_matches(candidates()).len(), MAX_FILES);
    let selected = select_saved_memory(query, candidates(), Some(&Scorer)).await;
    assert_eq!(
        selected.iter().map(|hit| hit.filename.as_str()).collect::<Vec<_>>(),
        ["order.md", "plan.md"]
    );
    assert!(
        select_saved_memory("invalid batch", candidates(), Some(&Scorer))
            .await
            .is_empty()
    );
}
