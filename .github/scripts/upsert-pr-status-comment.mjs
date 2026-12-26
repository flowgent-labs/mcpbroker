#!/usr/bin/env node

const { GITHUB_REPOSITORY, GH_TOKEN, PR_NUMBER, RUN_URL, RESULTS } = process.env;
const kind = process.argv[2];
if (!GITHUB_REPOSITORY || !GH_TOKEN || !RUN_URL || !/^\d+$/.test(PR_NUMBER ?? "") || !["ci", "release"].includes(kind)) {
  throw new Error("Missing PR status comment context");
}

const results = JSON.parse(RESULTS);
const marker = `<!-- mcpbroker-${kind}-status -->`;
const build = results["build-and-test"]?.outputs;
const release = results.prepare?.outputs;
const tag = kind === "ci" ? build?.dirty_tag : release?.version;
const body = [
  marker,
  `## MCPBroker ${kind === "ci" ? "PR CI" : "release"}`,
  "",
  `[Actions run and evidence](${RUN_URL})`,
  "",
  ...Object.entries(results).map(([job, result]) => `- ${job}: ${result.result}`),
  ...(tag ? [`- Runtime image: \`ghcr.io/${GITHUB_REPOSITORY}:${tag}\``] : []),
  ...(kind === "release" && results.publish?.result === "success" && release?.tag
    ? [`- [GitHub release](https://github.com/${GITHUB_REPOSITORY}/releases/tag/${release.tag})`]
    : []),
].join("\n");

const base = `https://api.github.com/repos/${GITHUB_REPOSITORY}`;
async function request(url, method = "GET", data) {
  const response = await fetch(url, {
    method,
    headers: {
      Accept: "application/vnd.github+json",
      Authorization: `Bearer ${GH_TOKEN}`,
      "X-GitHub-Api-Version": "2022-11-28",
      "Content-Type": "application/json",
    },
    body: data && JSON.stringify(data),
  });
  if (!response.ok) throw new Error(`GitHub returned ${response.status} for ${method} ${url}`);
  return response;
}

const comments = `${base}/issues/${PR_NUMBER}/comments`;
let next = `${comments}?per_page=100`;
while (next) {
  const response = await request(next);
  const existing = (await response.json()).find(
    (comment) => comment.user?.login === "github-actions[bot]" && comment.body?.includes(marker),
  );
  if (existing) {
    await request(`${base}/issues/comments/${existing.id}`, "PATCH", { body });
    process.exit(0);
  }
  next = response.headers.get("link")?.match(/<([^>]+)>; rel="next"/)?.[1];
}
await request(comments, "POST", { body });
