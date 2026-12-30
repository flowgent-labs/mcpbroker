CREATE DATABASE IF NOT EXISTS e2e_autonomy_operations_flink;

CREATE TABLE IF NOT EXISTS e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_log
(
    period UInt8,
    visit_date Date,
    channel LowCardinality(String),
    visits String
)
ENGINE = MergeTree ORDER BY (period, visit_date, channel);

CREATE TABLE IF NOT EXISTS e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_growth
(
    growth_rate Float64
)
ENGINE = ReplacingMergeTree ORDER BY tuple();

-- Match the same four weekdays and three acquisition channels in both windows.
-- A reporting export adds thousands separators in the comparison window.
INSERT INTO e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_log VALUES
    (1, '2026-12-14', 'direct',   '680'),
    (1, '2026-12-14', 'organic',  '710'),
    (1, '2026-12-14', 'referral', '745'),
    (1, '2026-12-15', 'direct',   '780'),
    (1, '2026-12-15', 'organic',  '800'),
    (1, '2026-12-15', 'referral', '820'),
    (1, '2026-12-16', 'direct',   '840'),
    (1, '2026-12-16', 'organic',  '865'),
    (1, '2026-12-16', 'referral', '890'),
    (1, '2026-12-17', 'direct',   '920'),
    (1, '2026-12-17', 'organic',  '960'),
    (1, '2026-12-17', 'referral', '590'),
    (2, '2026-12-21', 'direct',   '842'),
    (2, '2026-12-21', 'organic',  '895'),
    (2, '2026-12-21', 'referral', '930'),
    (2, '2026-12-22', 'direct',   '960'),
    (2, '2026-12-22', 'organic',  '1,005'),
    (2, '2026-12-22', 'referral', '1,024'),
    (2, '2026-12-23', 'direct',   '1,048'),
    (2, '2026-12-23', 'organic',  '1,086'),
    (2, '2026-12-23', 'referral', '1,111'),
    (2, '2026-12-24', 'direct',   '1,150'),
    (2, '2026-12-24', 'organic',  '1,200'),
    (2, '2026-12-24', 'referral', '749');

CREATE USER IF NOT EXISTS report_reader IDENTIFIED BY 'fixture-reader';
GRANT SELECT ON e2e_autonomy_operations_flink.* TO report_reader;
