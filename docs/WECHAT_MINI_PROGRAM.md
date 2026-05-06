# WeChat Mini Program Feasibility

Status: research document for v0.8.15 / #758. No runtime code is implemented
here.

Last researched: 2026-05-06.

## Executive Summary

A WeChat Mini Program can plausibly host a DeepSeek web IDE surface through a
`web-view`, with all execution and agent work running on backend sandboxes.
This should be treated as a high-risk compatibility track, not a straightforward
port of the existing desktop/browser experience.

The main reason is the editor/terminal layer:

- WeChat `web-view` is a full-page web container for external HTTPS pages, but
  it has domain, account, and JS bridge limits.
- Monaco is the editor behind VS Code, but Microsoft explicitly does not
  support Monaco in mobile browsers or mobile web app frameworks.
- xterm.js officially targets modern evergreen desktop browsers; mobile WebView
  behavior needs device proof.
- Public evidence shows Mini Programs with code-edit-and-run flows exist, but I
  did not find public evidence that a production Mini Program is successfully
  shipping Monaco plus xterm.js inside WeChat `web-view`.

Recommended v0.8.15 conclusion: proceed only with a device prototype before
committing product scope. Keep CodeMirror/Ace or a lightweight textarea editor
as fallback for the Mini Program surface.

## Sources

- WeChat `web-view` component:
  <https://developers.weixin.qq.com/miniprogram/dev/component/web-view.html>
- WeChat Mini Program operating rules:
  <https://developers.weixin.qq.com/miniprogram/product/>
- WeChat open service categories and qualifications:
  <https://developers.weixin.qq.com/miniprogram/product/material/>
- WeChat Mini Program filing guide:
  <https://developers.weixin.qq.com/miniprogram/product/record/record_guidelines.html>
- WeChat third-party Mini Program code APIs, mirrored by `wechatpy`:
  <https://docs.wechatpy.org/zh_CN/stable/_modules/wechatpy/client/api/wxa.html>
- WeChat third-party template library mirror:
  <https://wdk-docs.github.io/wxopen-docs/wxapp/temp-lib.html>
- WeChat developer-tool third-party platform notes mirror:
  <https://wdk-docs.github.io/wxa-docs/app/devtools/ext.html>
- Monaco Editor:
  <https://github.com/microsoft/monaco-editor>
- xterm.js:
  <https://github.com/xtermjs/xterm.js>
- Tencent Cloud Mini Program host environment:
  <https://www.tencentcloud.com/document/product/1219/61737>
- Tencent Kubernetes Engine for Serverless:
  <https://intl.cloud.tencent.com/products/tkeserverless>
- Tencent CloudBase Run:
  <https://docs.cloudbase.net/en/run/introduction>
- Tencent Cloud CubeSandbox:
  <https://github.com/TencentCloud/CubeSandbox>
- Alibaba Cloud Elastic Container Instance:
  <https://www.alibabacloud.com/help/en/eci/user-guide/overview>
- Alibaba Cloud ACK Serverless:
  <https://www.alibabacloud.com/help/en/ack/serverless-kubernetes/product-overview/ask-overview>
- Public Mini Program code-editor example:
  <https://www.cnblogs.com/tinyblog/p/17935738.html>

## A. Monaco + xterm.js in WeChat `web-view`

### What `web-view` Provides

The WeChat `web-view` component is a container for web pages and automatically
fills the Mini Program page. Important product constraints:

- Personal Mini Program accounts cannot use `web-view`.
- External pages must use a configured business domain in the Mini Program
  management console.
- Communication between the embedded page and the Mini Program is limited to
  WeChat JSSDK-supported APIs such as `wx.miniProgram.postMessage`.
- In-app iframes also need domains on the allow-list.
- The embedded page itself must comply with WeChat embedded-webpage rules,
  including filing/record requirements and service-category alignment.

For DeepSeek, this means the Mini Program shell should be thin:

1. Login/session routing in native Mini Program pages.
2. A full-screen `web-view` that opens an HTTPS IDE URL.
3. The web IDE talks directly to DeepSeek runtime/sandbox services over HTTPS
   and WebSocket/SSE.
4. The Mini Program bridge is used for identity handoff, share/navigation, and
   coarse lifecycle events, not high-frequency terminal/editor traffic.

### Runtime Engines: X5, XWeb, and WKWebView

The issue text asks specifically about Tencent X5 on Android and WKWebView on
iOS. Current Tencent Cloud Mini Program platform docs describe:

- iOS/iPadOS: logic layer in JavaScriptCore; view layer rendered by WKWebView.
- Android: logic layer in V8; view layer rendered by Tencent's XWeb engine based
  on Mobile Chromium.

Older ecosystem material often says "X5" or "TBS X5" for WeChat Android web
rendering. Treat Android as X5/XWeb-family Chromium, not as ordinary Chrome.
The compatibility matrix should test real WeChat Android, real WeChat iOS,
WeChat Developer Tools, and at least one low-memory Android device.

### Monaco Feasibility

Monaco is attractive because it aligns with VS Code, but it is a weak fit for
Mini Program mobile editing:

- The Monaco README calls it a browser-based code editor and notes it is
  generated from VS Code sources.
- Monaco language services rely on web workers; the README notes workers cannot
  be created from `file://` and should be loaded from `http://` or `https://`.
- The Monaco FAQ explicitly says the editor is not supported in mobile browsers
  or mobile web app frameworks.

Conclusion: Monaco may render in a WeChat `web-view` because the page is just
HTTPS web content, but the project should not depend on official Monaco support
for mobile WebViews. Expected risks are keyboard behavior, IME composition,
selection handles, viewport resize when the soft keyboard opens, worker loading,
memory pressure, and gesture conflicts.

### xterm.js Feasibility

xterm.js is a browser terminal component used by VS Code and cloud IDEs. Its
README says official browser support generally means the latest Chrome, Edge,
Firefox, and Safari. It does not give a WeChat WebView support guarantee.

For Mini Program use:

- Use a backend PTY over WebSocket/SSE; do not execute code inside the Mini
  Program.
- Expect fit/addon measurement issues when the soft keyboard changes viewport
  height.
- Prefer a command palette and task-log view for normal mobile use, with xterm
  as an advanced escape hatch.
- Disable broad clipboard/file upload behaviors until reviewed against WeChat
  platform rules.

### Existing Code Editor Evidence

I found a public article for the "CJavaPY 编程之路" Mini Program showing a
"代码运行" flow with an editor that runs C/C++, C#, Java, Python, and
JavaScript. That is useful evidence that code editing and remote execution can
exist inside a Mini Program review envelope.

I did not find a public, inspectable example proving Monaco plus xterm.js inside
WeChat `web-view` on both Android and iOS. The prototype should answer this
before product commitment:

- Monaco ESM bundle with worker loading from HTTPS.
- One 500-line file and one 5,000-line file.
- Chinese/English IME input.
- Hardware keyboard and soft keyboard.
- xterm.js fit, copy/paste, ANSI color, alternate screen, and WebSocket reconnect.
- Background/foreground lifecycle.
- WeChat Android X5/XWeb and iOS WKWebView.

## B. Service-Provider Account and Template Publishing

The relevant WeChat path is the Open Platform third-party platform / service
provider model. The service provider develops one template Mini Program and
uses the third-party platform APIs to upload, audit, and release authorized
customer Mini Programs.

Required pieces:

1. A WeChat Open Platform account for the service provider.
2. Developer qualification/verification appropriate for the business entity.
3. A third-party platform app with reviewed basic information.
4. Callback URLs for authorization events, message encryption/decryption, and
   component ticket handling.
5. Required API scopes for "acting on behalf of Mini Programs" such as code
   management, category/page discovery, audit, release, and domain setup where
   applicable.
6. One development Mini Program bound to the third-party platform for template
   development.
7. Authorized customer Mini Programs that grant the third-party platform access.

Template publishing flow:

1. Upload code from developer tooling into the third-party platform draft box.
2. Add a draft to the template library and record the template ID.
3. For each authorized Mini Program, call `wxa/commit` with the template ID,
   `ext_json`, user version, and user description.
4. Fetch categories and pages for the authorized Mini Program.
5. Call `wxa/submit_audit` with the correct category/page payload.
6. Poll audit status or consume audit result notifications.
7. If approved, call `wxa/release`.
8. Track quotas. The mirrored `wechatpy` client includes `wxa/queryquota` for
   service-provider monthly audit quota and speed-up quota.

Operational implications for DeepSeek:

- The template must not include README/marketing-only pages; reviewers need a
  complete, runnable Mini Program.
- If the `web-view` IDE is central, business domains must be configured before
  audit.
- If the app requires login, provide reviewer credentials that expose all core
  functions.
- Any customer-specific deployment must keep service category, filings, and
  qualifications aligned with the actual Mini Program content.

## C. Sandbox Infrastructure Options

The Mini Program should never run arbitrary user code locally. The backend must
provide per-user or per-session isolation, quotas, network policy, file cleanup,
and audit logs.

### Tencent Cloud

| Option | Fit | Notes |
|---|---|---|
| Tencent CloudBase Run | Simple containerized backend hosting | Good for API, auth bridge, static web IDE, and orchestration services. It is not by itself a per-user untrusted-code sandbox. |
| TKE Serverless | Per-session Kubernetes Pods without managing nodes | Strong candidate for isolated worker pods. Tencent says it is Kubernetes-compatible, billed by actual container resources, and provides secure container isolation. |
| TKE managed cluster | More control for long-lived services | Useful if the sandbox layer needs custom networking, storage, GPU, or daemon-level controls. More ops burden than serverless. |
| CubeSandbox | AI-agent/code-execution sandbox layer | Strongest match for untrusted code execution. It uses RustVMM/KVM microVMs, E2B-compatible APIs, dedicated guest kernels, eBPF network isolation, and single-node or cluster deployment. Requires KVM-capable x86_64 Linux/bare-metal style infrastructure. |

Pragmatic Tencent architecture:

1. CloudBase Run hosts auth, API, and the web IDE.
2. TKE Serverless runs short-lived build/test workers for lower-risk tasks.
3. CubeSandbox handles arbitrary code execution and agent tool execution.
4. COS/CFS store user artifacts with TTL cleanup.
5. CLB/API Gateway terminates HTTPS and enforces rate limits.

### Alibaba Cloud

| Option | Fit | Notes |
|---|---|---|
| Elastic Container Instance (ECI) | Direct serverless container group per task/session | Good for ephemeral worker containers. ECI gives vCPU, memory, image, network, and storage controls without managing servers. |
| ACK Serverless / ACS | Kubernetes-native serverless pods | ACK Serverless uses ECI and lightweight virtual sandbox isolation. Alibaba notes that new ACK Serverless cluster creation is disabled for users who had never created one as of 2025-02-17; new users should use ACS or ACK Managed Pro serverless resources. |
| ACK managed cluster + ECI profile | More control with Kubernetes integration | Good if DeepSeek needs standard Kubernetes APIs, operators, logging, and mixed node/serverless workloads. |
| Function Compute / SAE | API and orchestration support | Useful for control-plane jobs, not enough alone for arbitrary terminal-like code execution. |

Baseline sandbox controls on either cloud:

- One sandbox per user session or task, never shared between tenants.
- TTL and hard kill after inactivity.
- CPU, memory, disk, process, and wall-clock limits.
- No privileged containers, no hostPath, no Docker socket.
- Egress allow-list by default; no arbitrary Internet unless explicitly needed.
- Per-session object-storage prefix and automatic deletion.
- Captured stdout/stderr/events for moderation and support.
- Human-readable safety copy when code execution is refused.

## D. Education-Category Regulatory Path

This section is not legal advice. It is the implementation-facing checklist
from the public WeChat docs and China filing flow.

### Category Choice

The Mini Program must choose service categories matching the actual product.
WeChat operating rules say the provided services/content must match the chosen
category and labels, and category mismatch is a violation.

Possible category posture:

- If it is a coding tool for self-directed work: consider whether a tool or
  productivity category is more accurate than education.
- If it markets courses, curriculum, quizzes, tutoring, or classroom workflows:
  use the relevant education category.
- If it hosts multiple schools/training providers: expect platform-style
  education requirements, cooperation agreements, and qualification review.
- If it provides live/video course content: review the online video course
  requirements; WeChat's category table lists heavier qualifications for some
  video-course cases.
- If it involves K-12 off-campus tutoring, treat it as high regulatory risk and
  expect education-department approval/pre-approval requirements.

From the WeChat category table:

- Non-personal "学历教育（培训机构）" requires a private school operating permit
  and business/license materials.
- Non-personal "学历教育（学校）" requires public-school establishment proof or a
  private school operating permit.
- "教育平台" can require cooperation agreements, partner school/training
  qualifications, developer commitments, and proof of good platform operation.
- "在线视频课程" for public schools or training institutions lists multiple
  documents, including school/training credentials and audiovisual/course
  approvals.
- Personal subject Mini Programs include education subcategories such as online
  education, but personal accounts cannot use `web-view`, so this path is not
  viable for the web IDE architecture.

### Filing and Approval Flow

The official Mini Program filing guide points to these legal constraints:

- Mobile Internet applications must handle filing/license procedures.
- Non-commercial Internet information services require filing; commercial
  services require licensing.
- Internet services involving education, news, publication, medical/health,
  drugs/medical devices, culture, radio/film/TV, etc. may require competent
  authority approval before filing.

Operational flow:

1. Verify the entity and Mini Program account.
2. Choose the service category that matches the real product.
3. Prepare category qualifications and pre-approval documents if required.
4. Complete Mini Program filing:
   - entity and responsible-person information;
   - Mini Program information;
   - pre-approval/special approval documents where applicable;
   - face/person verification;
   - platform preliminary review;
   - MIIT SMS verification within the required window;
   - provincial communications administration review.
5. Configure HTTPS service domains and `web-view` business domains.
6. Upload template code through the service-provider flow.
7. Submit for WeChat audit with reviewer credentials and complete feature
   access.
8. Release only after audit approval and filing/qualification status are clean.

### Product/Content Compliance Risks

For an AI coding education Mini Program, the likely audit risks are:

- `web-view` page not filed or domain not configured.
- Actual content does not match education category selection.
- Login wall prevents reviewer from seeing the core function.
- User-generated content or AI output lacks moderation and complaint handling.
- Code execution can generate unsafe, abusive, or policy-violating content.
- The app appears to provide unverified developer program downloads or unsafe
  executable artifacts.
- The app routes users to external websites/apps for core functionality in a
  way reviewers view as bypassing Mini Program rules.
- Claims around official Tencent/WeChat partnership, certifications, or
  educational outcomes cannot be substantiated.

## Prototype Gate

Do not start a full Mini Program build until this prototype passes:

- Enterprise/non-personal Mini Program account with `web-view` access.
- HTTPS web IDE under a configured business domain.
- Monaco or fallback editor loads on real WeChat Android and iOS.
- xterm.js or fallback task-log terminal connects to a backend PTY.
- Soft keyboard, IME, paste, selection, resize, and background/foreground are
  tested on real devices.
- A server-side sandbox can execute a short Python/Node command with TTL,
  network policy, and artifact cleanup.
- Reviewer path has a complete demo account and no README/marketing dependency.

