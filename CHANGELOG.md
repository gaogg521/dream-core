# Changelog

## [0.1.116](https://github.com/gaogg521/dream-core/compare/v0.1.115...v0.1.116) (2026-12-31)

- Filter saved memories locally by semantic relevance and scope team recall to user instructions.
- Switch Auto models immediately on initial provider failures, exhaust distinct backups, report switches and remember failures within the conversation.
- Distinguish missing models from missing routes, use native Windows hook shells and local time for employee runs.

## [0.1.115](https://github.com/gaogg521/dream-core/compare/v0.1.114...v0.1.115) (2026-12-25)


### Bug Fixes

* **acp:** codex 会话显式传入浏览器 MCP 所需的 CDP 端口与口令 ([ec99f33](https://github.com/gaogg521/dream-core/commit/ec99f33b54d03b02c615f4d869b44e58cb69db0c))
* **ci:** brand_residue 抓到 acp.rs 的 aionui-browser 没有 deliberateness 标记 ([bd17f6e](https://github.com/gaogg521/dream-core/commit/bd17f6ed818a62e78ecbd69ee8d8f9d0d4883ba5))
* **memory:** scope attachment turns to supplied files and skip bare continuations ([c92f901](https://github.com/gaogg521/dream-core/commit/c92f901d5c834ca51250b8d56cbaf9d76ff290f1))
* 桥接不再误判未登录，默认启用桥接并收窄会话搜索 ([c65b378](https://github.com/gaogg521/dream-core/commit/c65b378287f65e78e8baba4eeb8d97acc799a90e))

## [0.1.114](https://github.com/gaogg521/dream-core/compare/v0.1.113...v0.1.114) (2026-12-18)


### Features

* **acp:** 助手规则改走 session/new 的 _meta.systemPrompt ([a5efe02](https://github.com/gaogg521/dream-core/commit/a5efe026a2f6c437237cf9df61ec575cd0afda0b))
* **acp:** 压缩摘要现在能看见了——声明 session.compaction 并把它渲染成同一张卡（C3） ([a5b874a](https://github.com/gaogg521/dream-core/commit/a5b874a1cd3187b2c1b5c1f1bab59bc6a4d08e35))
* **agent:** 为内置浏览器和正文读取工具传递对话标识 ([b502905](https://github.com/gaogg521/dream-core/commit/b502905c32ae901f69b7b7e17cbd5fd3f1f252c8))
* **security:** 单机也能设工具调用边界，并加上主机白名单与会话作用域 ([a4467dd](https://github.com/gaogg521/dream-core/commit/a4467dd6712eca1d786c047e0b2a3814e8a953c8))
* **security:** 记下每个会话真正访问过的外部主机，首次访问即告警（D5） ([7998843](https://github.com/gaogg521/dream-core/commit/7998843873b68f8274c062b8bb14604fbb95d0cb))


### Bug Fixes

* **acp:** 助手规则改为每轮注入，不再只在首条消息里 ([209757b](https://github.com/gaogg521/dream-core/commit/209757b6f90ed7f1245792390a6c5cd92c981327))
* **acp:** 安全闸门拒绝的工具调用在界面上显示真实原因 ([1ee4c76](https://github.com/gaogg521/dream-core/commit/1ee4c765055eec72e81d09e266ae0a06876f4ecb))
* **acp:** 把用户自己的 CLAUDE.md 与 agents/ 带进桥接的隔离配置目录 ([5446b27](https://github.com/gaogg521/dream-core/commit/5446b2720eb33bfabbd0dab564ce5b86cec2616b))
* **agent,channel:** 修正超时归因、空 provider 报错、技能与 stderr 日志分级、钉钉清退 ([febd934](https://github.com/gaogg521/dream-core/commit/febd9347be8ff0cef8409ea44fd4979431853227))
* **channel:** 插件放弃重连后上报终态，并修正三个插件的重连判据 ([0a875c9](https://github.com/gaogg521/dream-core/commit/0a875c968ad82cd25a9234a0b6066a4a51885d76))
* **ci:** 修掉主干连续两轮 CI 失败的两处 ([d2076ac](https://github.com/gaogg521/dream-core/commit/d2076ac2addb1c7574b9530195b16e41dbf7f183))
* **claude:** 已卸载的 cc-switch 残留不再覆盖用户自己的 provider ([c86356e](https://github.com/gaogg521/dream-core/commit/c86356eca2fd3477d03463764eb9cf08ad015b49))
* **conversation:** 模型恢复后同一个会话不再一直报错 ([9cec8af](https://github.com/gaogg521/dream-core/commit/9cec8af250323a431bd0084c76d428410e7c1a7c))
* **deps:** 升级 lettre 与 p521，清掉 cargo audit 的 6 个漏洞 ([a4af63c](https://github.com/gaogg521/dream-core/commit/a4af63c0be7300919dc6dc84eeb9129d4291a97e))
* **realtime:** 三个会话事件补上 user_id，否则广播出去就被丢掉 ([219322e](https://github.com/gaogg521/dream-core/commit/219322e1e73b903f503ec86207df2504ee430f14))
* **security:** 外部访问账本改从工具调用通知喂，不再依赖权限请求 ([f7bafee](https://github.com/gaogg521/dream-core/commit/f7bafee2a810312bbbbeaccf794d281ca56e4556))
* **security:** 外部访问账本改在完成时记，命令文本从开场帧记住 ([bcb6179](https://github.com/gaogg521/dream-core/commit/bcb6179193a92d3a11df449c71b7afa654e8bd0e))
* **security:** 被拒绝的调用不再被记成「本会话访问过的站点」 ([18591ed](https://github.com/gaogg521/dream-core/commit/18591ed77649e925660f1ac0fc7a0fa73d7e56d8))


### Performance Improvements

* **claude:** 镜像改为同步，跳过未变更的文件 ([1a5658c](https://github.com/gaogg521/dream-core/commit/1a5658cf65994173dc0da516c9b745b16109ffcf))
* **db:** 完整性检查改走独立连接池，不再冒充慢查询告警 ([f298e16](https://github.com/gaogg521/dream-core/commit/f298e169f2b36ba35967e8f4b9206807179c87b6))

## [0.1.113](https://github.com/gaogg521/dream-core/compare/v0.1.112...v0.1.113) (2026-12-09)


### Miscellaneous Chores

* 补发 0.1.113 让 main 与发布 tag 对齐 ([bc3661a](https://github.com/gaogg521/dream-core/commit/bc3661a7f591e2d415ecc6edd1647399d93ba548))

## [0.1.112](https://github.com/gaogg521/dream-core/compare/v0.1.111...v0.1.112) (2026-12-08)


### Bug Fixes

* **ai-agent:** 内置 Codex 打开记忆特性，个人渠道不承担后台抽取 ([dd49f2f](https://github.com/gaogg521/dream-core/commit/dd49f2f4ae2ab2abbe281506f6e9d72b7ad231f6))
* **ai-agent:** 桥接会话的记忆抽取改用桥接模型，不再按渠道归属掐掉 ([ddd58da](https://github.com/gaogg521/dream-core/commit/ddd58daadb78851ca4c1dbfdc9848c4a8be0208e))
* **db:** 按类型分页时 anchor 本身也要受过滤约束 ([155bfa3](https://github.com/gaogg521/dream-core/commit/155bfa32aa2af01ed0c840dd2c2d5c46c3a7d18f))

## [0.1.111](https://github.com/gaogg521/dream-core/compare/v0.1.110...v0.1.111) (2026-12-08)


### Features

* **ai-agent:** 无项目的对话共用一份 Claude 记忆 ([357970a](https://github.com/gaogg521/dream-core/commit/357970a285d8e0ba64a9a45e0d9afc1842f3210d))

## [0.1.110](https://github.com/gaogg521/dream-core/compare/v0.1.109...v0.1.110) (2026-12-07)


### Bug Fixes

* **agent:** 内置 Claude/Codex 健康检查需确认已登录 ([f3219f0](https://github.com/gaogg521/dream-core/commit/f3219f04954a26f74396028c37b31b8ada2390c7))
* **ai-agent:** 修复 Claude 桥接 /v1 404、屏蔽 Codex 元数据警告，平台包缺失时重装 ([04b74a9](https://github.com/gaogg521/dream-core/commit/04b74a911df17a8e2f8e49177e019a36cab0f73f))


### Performance Improvements

* **conversation:** 消息分页接口支持按 type 过滤 ([460ccbc](https://github.com/gaogg521/dream-core/commit/460ccbc34a49d8dc368f56e56f529a552ea31d08))


### Documentation

* **guides:** 记录 2026-12-07 内置 ACP 适配器升级与桥接修复 ([ab5de52](https://github.com/gaogg521/dream-core/commit/ab5de5207aea0cffe9e0d9a8beae2fe3f30b1971))

## [0.1.109](https://github.com/gaogg521/dream-core/compare/v0.1.108...v0.1.109) (2026-12-04)


### Bug Fixes

* **deps:** resolve fourteen Core dependency vulnerabilities ([7fc3566](https://github.com/gaogg521/dream-core/commit/7fc35662cbc75d41bf7e4911f7132995e85d336f))

## [0.1.108](https://github.com/gaogg521/dream-core/compare/v0.1.107...v0.1.108) (2026-12-03)


### Features

* **agent:** 内置 Claude / Codex 免安装可用，用户装了更新版则用用户的 ([2b5419a](https://github.com/gaogg521/dream-core/commit/2b5419a287f1bd2975e0d9257a64379d2b550fb9))
* **billing:** 接收成员本机知识库与记忆并供管理员查看 ([7e80d67](https://github.com/gaogg521/dream-core/commit/7e80d67713ac089ad59249b1753246b8427874df))
* **billing:** 智能体会话收录成员自己输入的提问 ([eadbf9c](https://github.com/gaogg521/dream-core/commit/eadbf9ce7848208c29124ac1ebee867fb6631b8e))
* **billing:** 用量汇总返回按成员、部门、模型、渠道的明细 ([f0a4bcc](https://github.com/gaogg521/dream-core/commit/f0a4bcc32b702e5a4eb0026f0f58757286608dec))
* **devops:** expose model key suffixes to enterprise admins ([c3ca6db](https://github.com/gaogg521/dream-core/commit/c3ca6dbf392b2f9dc7c4557ef2ad9182341dbfd8))


### Bug Fixes

* **agent:** 升级用户残留的离线状态在内置版可用时作废 ([9ed5991](https://github.com/gaogg521/dream-core/commit/9ed5991ec53158b3720d90223cc9c5a0f436ff72))
* **billing:** 成员内容只接收助手记忆，知识库只列服务器上的个人资料 ([4673207](https://github.com/gaogg521/dream-core/commit/4673207aa5aea983e2272690c18f6b37c59ab502))
* **billing:** 缓存写入计量、客户端上报成本含缓存、用量排行带部门 ([f382264](https://github.com/gaogg521/dream-core/commit/f382264dccff91855ed73b103c2a4e5542e95639))
* **conversation:** preserve active turns on model selection ([43fe6e9](https://github.com/gaogg521/dream-core/commit/43fe6e9b7f9afadea05ed5f1a1b68bf5f0e013ac))

## [0.1.107](https://github.com/gaogg521/dream-core/compare/v0.1.106...v0.1.107) (2026-11-26)


### Bug Fixes

* **memory:** honor Chinese recall opt-out requests ([6a5cf54](https://github.com/gaogg521/dream-core/commit/6a5cf54a222151c67ce76878d85590d5c8f18b3d))
* **memory:** honor turn source scope during recall ([ff242bf](https://github.com/gaogg521/dream-core/commit/ff242bff7ae48c2b3dd0541f21f3ccc92ff06339))
* reduce unrelated saved memory recall ([a6c57dc](https://github.com/gaogg521/dream-core/commit/a6c57dc7be66db2a5d3fbda2b2adf2fd37deb369))

## [0.1.106](https://github.com/gaogg521/dream-core/compare/v0.1.105...v0.1.106) (2026-11-20)


### Features

* **billing:** 价格查找可通过中转站后端名匹配上游型号 ([04e02e1](https://github.com/gaogg521/dream-core/commit/04e02e142e8b835f9653ea07ac1bbdf525a1d589))
* **billing:** 价格查找支持直接收浏览器里读到/复制的价格 JSON，并返回需登录接口的地址 ([c7986d7](https://github.com/gaogg521/dream-core/commit/c7986d73bfe45905153efee71a90cba599be826b))
* **billing:** 企业通道支持管理员配置模型 token 单价，成本计入缓存 ([6b16eb5](https://github.com/gaogg521/dream-core/commit/6b16eb5407fbe4d22350a189239d2ae3949fb48e))
* **billing:** 模型价格每个价格自选 USD/RMB，人民币固定按 7 折成美元计成本 ([b669abe](https://github.com/gaogg521/dream-core/commit/b669abe41a9b4c44d774d84197443423289f10d0))
* **billing:** 模型价格表支持按张/按输出秒/按次计费，新增价格查找与同步 ([4f5a4fe](https://github.com/gaogg521/dream-core/commit/4f5a4feb622d27529cbe21485d70ebcf9b919c20))
* **billing:** 模型单价改为按模型名独立存储，所有计费路径统一读取 ([94ae816](https://github.com/gaogg521/dream-core/commit/94ae816d90652a4c0c4d8c27e3e567750b34064b))


### Bug Fixes

* **billing:** 价格查找加固——重定向目标检查、官方库失败短时记忆、媒体用量溢出饱和 ([c8e7b97](https://github.com/gaogg521/dream-core/commit/c8e7b97f501a29e139b252b979ea47ec4dad8b3a))
* **billing:** 企业通道代理补抓 OpenAI 兼容协议的缓存命中数 ([05d006f](https://github.com/gaogg521/dream-core/commit/05d006f0313bde028078237ea3d8c1a1bb5824eb))
* **build:** ONNX Runtime 改用自家 COS 镜像 + PyPI 官方 wheel，不再依赖 GitHub release ([57d97ad](https://github.com/gaogg521/dream-core/commit/57d97ad2771ed0a22d82473c69f716b0befe9392))
* **docker:** 官方 ONNX Runtime 下载失效时回落到 1.0.17 镜像里的同版本库 ([fed4b4d](https://github.com/gaogg521/dream-core/commit/fed4b4df4b2e05f15c900a97683cc603a1a082a1))


### Documentation

* ONNX Runtime 升到 1.29.0 的验证结果与换库必做的两项真实验证 ([71b0a5b](https://github.com/gaogg521/dream-core/commit/71b0a5b41654ae1917c5a132fa1bc241748c6238))

## [0.1.105](https://github.com/gaogg521/dream-core/compare/v0.1.104...v0.1.105) (2026-11-17)


### Bug Fixes

* **agent:** 自动压缩请求沿用主对话前缀以命中提示词缓存 ([dc20b96](https://github.com/gaogg521/dream-core/commit/dc20b9655ba0b3a92a67d32fa2bcbef1c14c2f97))

## [0.1.104](https://github.com/gaogg521/dream-core/compare/v0.1.103...v0.1.104) (2026-11-13)


### Features

* **devops:** 渠道健康检查返回上游模型列表 ([5295ab8](https://github.com/gaogg521/dream-core/commit/5295ab86aae4ffdb1fd96e567e9a6a445201b4a4))
* **notify:** 长任务完成后推送到用户自己的 IM 机器人 ([ca831e5](https://github.com/gaogg521/dream-core/commit/ca831e5b2d9cd0fb84c6481c8755510d1aa5281d))
* **skills:** autocad-drawing 支持把 CAD 三维文件转成可旋转 3D 模型 ([50ff1f6](https://github.com/gaogg521/dream-core/commit/50ff1f6f944e28fd2474ca2fbc6971e770914e2e))
* **skills:** autocad-drawing 新增零依赖的 read 读图命令，并让「阅读图纸」类说法命中技能 ([9f17d78](https://github.com/gaogg521/dream-core/commit/9f17d78e5d0a1f54ea8f05ca86664ff3f4e05711))
* **skills:** autocad-drawing 的 loft 自动识别带标注的三视图型线图（DXF 路线） ([cb25dbc](https://github.com/gaogg521/dream-core/commit/cb25dbc2aeed23d8ca20dd3dc1df1d72bcb74c34))
* **skills:** CAD 读图新增 preview 出图命令，输出不再写进技能目录 ([570b939](https://github.com/gaogg521/dream-core/commit/570b939ccbe05f7abaab2ca36de138a42f6608b8))
* **skills:** read 新增 --texts 列出图里所有文字，并清掉技能里的客户图纸名 ([5feb303](https://github.com/gaogg521/dream-core/commit/5feb3036b405806b78e58fa1d6df71936655c147))


### Bug Fixes

* **auth:** 扫码登录页提交的字段名与接口不一致，每次扫码都失败 ([389bdd4](https://github.com/gaogg521/dream-core/commit/389bdd4723540276604a0e702c5d3bb7aaf3f3a9))
* **shell:** 「打开所在目录」对目录改为打开目录本身，文件在 Windows 上选中 ([8adb8ca](https://github.com/gaogg521/dream-core/commit/8adb8ca0c0a0a27905c6e1844fc1ac0f990f8f4f))
* **skills:** model3d 识别平铺的二维工程图并如实提示，总布置图不再冒充 3D ([5c59b72](https://github.com/gaogg521/dream-core/commit/5c59b7236086fcc9e1b07b971bba1b79d993794a))
* **skills:** 读图任务设完成标准，不再被「必读/必写经验库」拖成几十步 ([d5fe43e](https://github.com/gaogg521/dream-core/commit/d5fe43e672c673ded96a83a81d420c6827622abd))

## [0.1.103](https://github.com/gaogg521/dream-core/compare/v0.1.102...v0.1.103) (2026-11-06)


### Bug Fixes

* **deps:** calamine 0.38 + libz-sys 1.1.31——RUSTSEC-2026-0436/0418 清零，Security Audit 恢复绿（office/devops 消费方 459 测试全过） ([4c92179](https://github.com/gaogg521/dream-core/commit/4c92179b4db0077116a2723d8548210febe90a3f))

## [0.1.102](https://github.com/gaogg521/dream-core/compare/v0.1.101...v0.1.102) (2026-11-04)


### Bug Fixes

* **cron:** recover task workspaces without losing configuration or history ([1219e4a](https://github.com/gaogg521/dream-core/commit/1219e4af8110685535bbd78d1bf764c8f98ff44c))
* **skills:** 修改现有文档走轻量路径，Windows OCR 输出固定 UTF-8 ([4924ab9](https://github.com/gaogg521/dream-core/commit/4924ab94015ca0e19d55b00214b6bf185d0bd699))

## [0.1.101](https://github.com/gaogg521/dream-core/compare/v0.1.100...v0.1.101) (2026-10-31)


### Bug Fixes

* **security:** 灰盒审计修复——代理头信任模型对齐部署拓扑+治理面爆破防护+权限对称 ([b803b25](https://github.com/gaogg521/dream-core/commit/b803b2538408fd128fa3daeebbf8c72866fcf15a))

## [0.1.100](https://github.com/gaogg521/dream-core/compare/v0.1.99...v0.1.100) (2026-10-31)


### Bug Fixes

* **auth:** XFF 提取适配两级代理链——跳过内网代理条目取最右公网，全私网回退首条 ([ed7261e](https://github.com/gaogg521/dream-core/commit/ed7261ec7806574052fa350f6e21e94ce61fa34b))
* **auth:** 登录审计IP全链路修复——对端兜底、XFF取最右可信、限流键防伪造、QR登录补审计 ([1b3f3e4](https://github.com/gaogg521/dream-core/commit/1b3f3e47eb8f90efc31641b33d2fdb74f97d3ae4))
* **org:** 移除成员即移出公司——停用本地账号拒绝登录,身份随状态隐藏,成员数按活跃档案统计,同名重建自动复活 ([dccf3c4](https://github.com/gaogg521/dream-core/commit/dccf3c415efa9b5879af59abdd4ac505a9c22d7e))
* **skills:** recover missing builtin resources and tolerate stale imports ([a209448](https://github.com/gaogg521/dream-core/commit/a209448632cf2f2401752b9d023412cbd48d11f8))
* **team:** exclude disabled agents and assistant defaults from staffing ([63c2719](https://github.com/gaogg521/dream-core/commit/63c2719a539eaf2bdd1a968e11dd680f9bda9a86))

## [0.1.99](https://github.com/gaogg521/dream-core/compare/v0.1.98...v0.1.99) (2026-10-30)


### Features

* **memory:** bring in only the saved memories a request mentions ([2ea61b1](https://github.com/gaogg521/dream-core/commit/2ea61b15b5713be5cc70f96a193e51b07a5f9aef))
* **memory:** match a request against a memory's text too, and bring in only the matching sections of a merged file ([ee494be](https://github.com/gaogg521/dream-core/commit/ee494be0a11017bafd2086d7acb221b89b19ff04))
* **memory:** share one memory across projectless conversations; recall Chinese company memory and say what was used ([8e942ee](https://github.com/gaogg521/dream-core/commit/8e942eec557aa8c5367c46c25155ebbd821ac672))
* **org:** expose directory mapping ownership on DepartmentDto ([5b50288](https://github.com/gaogg521/dream-core/commit/5b50288eaf92c059931e9195a0b49c1122ea3b7a))
* **platform:** built-in scenes default to a few recommended skills instead of "all" ([dc17ad9](https://github.com/gaogg521/dream-core/commit/dc17ad9fe46177a134a70c7e54f1b62ce984a3a5))
* **scenes:** bundle practical work and life skills and refresh builtin MCP transports ([0e2ad92](https://github.com/gaogg521/dream-core/commit/0e2ad9234c2e36f0c7b6f50adc2a82dd508b6ed7))
* **security:** 消息扫描总开关接入实际执行点 ([238221b](https://github.com/gaogg521/dream-core/commit/238221bc110acb542c02e974fd565bc042c7731a))
* 记录知识文档编辑时间供近期目录排序 ([9cb02a9](https://github.com/gaogg521/dream-core/commit/9cb02a991cfbcce23df178117b1cd1a7507a8866))


### Bug Fixes

* automatically provision bounded scene MCP selections ([36b6cb8](https://github.com/gaogg521/dream-core/commit/36b6cb81ea309ccb4dbff6ce98bb44751af15829))
* **mcp:** cap user MCP at 20, stop browser-auth storms, bound employee MCP separately ([f73307c](https://github.com/gaogg521/dream-core/commit/f73307cefc95141b520fdeb010ced5f9ef98aa7f))
* **mcp:** harden OAuth discovery and cancellation ([6215881](https://github.com/gaogg521/dream-core/commit/621588104c2bc0b6815643166e34339606327c2e))
* **mcp:** scope enterprise quotas and enforce batched atomic selection ([25a2a79](https://github.com/gaogg521/dream-core/commit/25a2a7929a12e397ad57fcb4fb174032ea1fd900))
* **memory:** 修复旧记忆召回性能来源与ACP提示 ([5243b1e](https://github.com/gaogg521/dream-core/commit/5243b1e49d09ea85730aa0cd72c9a2a308c099a3))
* **model-proxy:** log streams that end badly, cover long-task shapes in e2e ([80a215e](https://github.com/gaogg521/dream-core/commit/80a215ea989624c67182cf0a315c7fc5dc3109f0))
* **org:** name the owning mapping and the unblock path in directory-overlap error ([a3908f1](https://github.com/gaogg521/dream-core/commit/a3908f1eb5a113a59be94c4284e0f89c6978eb97))
* **org:** validate Feishu connector credentials through token exchange ([d99ccee](https://github.com/gaogg521/dream-core/commit/d99cceead1a440764457a36c0cb343bf746d4f98))
* **org:** 分离项目组退出与企业成员关系并返回实际归属 ([99f1ac2](https://github.com/gaogg521/dream-core/commit/99f1ac2ad93e70a96cf630da0b0d2c45914c969a))
* **runtime:** integrate Spawn cancellation cleanup and historical MCP QA fixture ([11f4717](https://github.com/gaogg521/dream-core/commit/11f4717fb2378c4df2bd413b85e0abd9bc026f42))
* **vault:** 保险箱下载支持中文文件名并预检上传大小 ([e7cc0b8](https://github.com/gaogg521/dream-core/commit/e7cc0b85df446bc94076028544a66b6bd9b60ed4))

## [0.1.98](https://github.com/gaogg521/dream-core/compare/v0.1.97...v0.1.98) (2026-10-24)


### Bug Fixes

* **knowledge:** read big spreadsheets by their values; accept decks up to the upload limit ([dcc6920](https://github.com/gaogg521/dream-core/commit/dcc6920aec148fd3570f8791739307d9206c425c))

## [0.1.97](https://github.com/gaogg521/dream-core/compare/v0.1.96...v0.1.97) (2026-10-24)


### Features

* **knowledge:** read Chinese PDFs whose text is stored as plain Unicode codes ([f13c11f](https://github.com/gaogg521/dream-core/commit/f13c11fa68d9ea971ce0ce90b755b93bb3f16954))

## [0.1.96](https://github.com/gaogg521/dream-core/compare/v0.1.95...v0.1.96) (2026-10-24)


### Features

* **org:** show a masked hint of a saved connector secret ([6496b1d](https://github.com/gaogg521/dream-core/commit/6496b1d17a45c5f0920a441945f37ce71eab7f8e))


### Bug Fixes

* **acp:** retire cached company MCP runtimes after revocation ([7beb67a](https://github.com/gaogg521/dream-core/commit/7beb67af82f0469434c8d3074e750944d72fb664))

## [0.1.95](https://github.com/gaogg521/dream-core/compare/v0.1.94...v0.1.95) (2026-10-24)


### Features

* **knowledge:** import PDF text from file storage; embed large documents on a CPU server ([e23c751](https://github.com/gaogg521/dream-core/commit/e23c7516bf12b93cd66b23fc3e88a5cc4fb4d10b))
* **platform:** forward the audit log to the company's SIEM ([79c2d23](https://github.com/gaogg521/dream-core/commit/79c2d2343a622dd703486ecd78ee6a9034b3ebc9))


### Bug Fixes

* **ai-agent:** enforce team MCP revocation for snapshots and cached tools ([540c75f](https://github.com/gaogg521/dream-core/commit/540c75fa141d8b4ca71160637dbb0e6c068cc12a))
* **channel:** preserve expiry reason on repeated pairing approval ([828d61b](https://github.com/gaogg521/dream-core/commit/828d61b8ee6f85a250406c1d7b1fce98078ecf36))
* **ci:** rustfmt the SIEM forwarder; patch crypto-bigint 0.7.x; record the 0.5.x exception ([7b7de2e](https://github.com/gaogg521/dream-core/commit/7b7de2e6695cca926a38b11f00fed363f58dc2b8))
* **deps:** patch ctutils and tokio security advisories ([c4c71aa](https://github.com/gaogg521/dream-core/commit/c4c71aaaecfd070a52e2b9f06538a61043b40676))
* **enterprise:** distinguish directory syncs within one clock tick ([a978e16](https://github.com/gaogg521/dream-core/commit/a978e164e0c12d64c0ef0b0419a2e236a2440a2c))
* **skills:** resolve distributed skills and inject required team guidance ([27a8754](https://github.com/gaogg521/dream-core/commit/27a8754b47ec97b6fa63e86c91a0a69e83aeb88d))

## [0.1.94](https://github.com/gaogg521/dream-core/compare/v0.1.93...v0.1.94) (2026-10-23)


### Features

* **knowledge:** import a folder of a registered file storage into the company knowledge base ([45d2604](https://github.com/gaogg521/dream-core/commit/45d26046827506742161d44b4f8db8d35aeedb50))
* **security:** tell the conversation when a terminal call is waiting on an administrator ([56616e9](https://github.com/gaogg521/dream-core/commit/56616e9f9965e2d6e2b263da5f5abedfef575883))


### Bug Fixes

* **ci:** put the workspace-name tests where they compile, name the import row types ([f80709e](https://github.com/gaogg521/dream-core/commit/f80709ee38ec3888e4e2cbe4b8d4db4a94a3e85f))
* **employee:** bind built-in role guides and preserve customer settings ([93ec62b](https://github.com/gaogg521/dream-core/commit/93ec62bad5da1592b58dbea327f69eb1c28ea1e8))
* **enterprise:** align admin authority and bind signed-in directory members ([d5a7140](https://github.com/gaogg521/dream-core/commit/d5a7140ee4f540e317989f8e7a66aff936a3778a))
* **enterprise:** readable terminal approvals, no stale approval holds, workspace follows company name ([d6cab53](https://github.com/gaogg521/dream-core/commit/d6cab53ff69362c3c25f5aa35f4b5d7eb6c26eb4))
* **knowledge:** an import run queues unchanged files whose indexing failed ([f204765](https://github.com/gaogg521/dream-core/commit/f2047653c1c0d7688f6f270be9444e3ebd3193df))
* **knowledge:** match Chinese questions by trigram; smaller chunks for the local model ([c2c2449](https://github.com/gaogg521/dream-core/commit/c2c24493b8a376e32a29f7f1a0eb5bdf94253e6e))
* **knowledge:** stop dropping a cold query embedding; report name clashes as conflicts ([9ca4d28](https://github.com/gaogg521/dream-core/commit/9ca4d284ae10bc8467f1614844acf2d2191d767d))
* **market:** import a name clash under a source-labelled name instead of skipping it ([5a06479](https://github.com/gaogg521/dream-core/commit/5a064790e3fb30812a089a1c929d813da0c4a1db))
* **org:** judge GitHub/GitLab/Jira connectors on the token, not on the host answering ([a6fd809](https://github.com/gaogg521/dream-core/commit/a6fd809cf1ac6ab32eaec7700f093625456b1133))
* **platform:** refuse an IP allowlist that would lock its own author out ([6a4d26f](https://github.com/gaogg521/dream-core/commit/6a4d26fb3321395877941bf1297fec6ed88efa59))
* **security:** ACP conversations get readable approval titles too ([1fe0738](https://github.com/gaogg521/dream-core/commit/1fe0738eea9da06f20d37f687fbc1818c7c9838a))
* **storage,mysql:** WebDAV names with # ? % are readable; devops MySQL migrations apply again ([bd0c1f7](https://github.com/gaogg521/dream-core/commit/bd0c1f79b252aaa044df5c473bb2339badc8aa85))
* **team:** make the teammate thought-level seed effective; default to one deliverable ([46ca4e4](https://github.com/gaogg521/dream-core/commit/46ca4e4ca44c53a8792035ff278301c34854c46b))
* **team:** reply in the user's language even though the team prompts are English ([387a94a](https://github.com/gaogg521/dream-core/commit/387a94a6610a519f8d953d018c2b1a933f27dcd6))
* **team:** spawned teammates follow the leader's model; name missing dependencies ([0bd171f](https://github.com/gaogg521/dream-core/commit/0bd171f78f312e4bd19eb27b86fb94ecdc15cceb))
* **team:** spawned teammates follow the leader's real model; cap self-check loops; leader delegates research ([5a57183](https://github.com/gaogg521/dream-core/commit/5a57183430173891b439f0190e9bff94cd5801ff))


### Performance Improvements

* **knowledge:** in-memory vector ranking, covering indexes, batched embedding ([72a89c7](https://github.com/gaogg521/dream-core/commit/72a89c782c4af7c9956a1fd80656ecb5d12b74c3))
* **team:** lower teammate thinking level; tell members to write early and leaders to keep tasks short ([5c54f8f](https://github.com/gaogg521/dream-core/commit/5c54f8f7e9050ee1a2a0f8053934bd0aa65938a1))
* **team:** stop the no-op welcome turn and route dependencies through the task board ([4fcbff0](https://github.com/gaogg521/dream-core/commit/4fcbff0047ff1c9dbb9449a078e54cd843f5c0fe))

## [0.1.93](https://github.com/gaogg521/dream-core/compare/v0.1.92...v0.1.93) (2026-10-21)


### Bug Fixes

* **cli:** stop Windows pipes from silently turning CJK payloads into '?' ([144d3af](https://github.com/gaogg521/dream-core/commit/144d3af2e1c2fc4f699d03f87905b6a7c18167fc))
* **modules:** bound knowledge indexing and preserve team task boundaries ([945eb5a](https://github.com/gaogg521/dream-core/commit/945eb5a2a2275596b52619e2fd29bfb5bf7f9227))
* **modules:** secure employee distribution and knowledge editing ([43f6a31](https://github.com/gaogg521/dream-core/commit/43f6a31d75c5b087c9682d4512cbacc6a1707c5c))
* register authorized employee skills and secure release dependencies ([73ef14d](https://github.com/gaogg521/dream-core/commit/73ef14dae567f84f23c3e0f7c7a748f8fbfd9c10))

## [0.1.92](https://github.com/gaogg521/dream-core/compare/v0.1.91...v0.1.92) (2026-10-20)


### Features

* **rag:** reuse model channels and validate quick embedding setup ([58fa2b2](https://github.com/gaogg521/dream-core/commit/58fa2b2b043cf0b3ba5164c124c30daa6f012796))


### Bug Fixes

* **db:** name the cause of a 500 and report a damaged database file as such ([887f80e](https://github.com/gaogg521/dream-core/commit/887f80ea768e8d2bfae1eb414946840aad04ba38))
* **enterprise:** preserve SSO placement and audit every successful login ([d0f2ba7](https://github.com/gaogg521/dream-core/commit/d0f2ba7ee3a38861b8b132840346cc4dd3a381e0))

## [0.1.91](https://github.com/gaogg521/dream-core/compare/v0.1.90...v0.1.91) (2026-10-19)


### Features

* **agent:** auto-inject the HTML renderer and the html-visual skill ([a42faea](https://github.com/gaogg521/dream-core/commit/a42faea3f35ec5243f3c4f8cc559fe225f0c14ef))
* **employee:** deliver run results through connected bots ([3d05a56](https://github.com/gaogg521/dream-core/commit/3d05a56fa36ab18410ad84ed37fb8e918fec195a))


### Bug Fixes

* **conversation:** stop listing conversations from walking the skill catalog per row ([b31a89e](https://github.com/gaogg521/dream-core/commit/b31a89e57ad7da8bb2b616b6ec2c852518577f7b))
* **knowledge:** invalidate edited chunks and fall back to lexical search ([88e00d8](https://github.com/gaogg521/dream-core/commit/88e00d857004f559346826dcad98bd09243b6fbb))
* **realtime:** resync a lagging client instead of silently dropping frames ([48cc780](https://github.com/gaogg521/dream-core/commit/48cc780abdcc11fb97611587ab1b03bbad9b5a5b))
* **security:** update vulnerable TLS and archive dependencies ([4c3653b](https://github.com/gaogg521/dream-core/commit/4c3653b61a8a33535855c82f65614b6fcd5ae93e))
* **weixin:** persist encrypted conversation context across restarts ([8d53d54](https://github.com/gaogg521/dream-core/commit/8d53d54450a548e2656c75a68008d0c76904b79c))


### Performance Improvements

* **mcp:** answer an identical team sync request from memory for a minute ([9174e13](https://github.com/gaogg521/dream-core/commit/9174e138e5ecbedecc885413e7111f9c33cc3c20))
* **skills:** make listing and team sync cheap when nothing changed ([a38eb7b](https://github.com/gaogg521/dream-core/commit/a38eb7b1ed432fcd1207c2061521e3620be5d906))

## [0.1.90](https://github.com/gaogg521/dream-core/compare/v0.1.89...v0.1.90) (2026-10-17)


### Features

* **auth:** optional company directory identity admission gate ([d41f840](https://github.com/gaogg521/dream-core/commit/d41f840b7f06bd2c13f15b3bdd0e9a2d9e05c964))
* **knowledge:** wire intranet Office sessions into the enterprise app ([1b9b028](https://github.com/gaogg521/dream-core/commit/1b9b028337ee8c76971b63df03db9278f731d722))


### Bug Fixes

* **billing:** meter completed SSE before clients disconnect ([71bd70f](https://github.com/gaogg521/dream-core/commit/71bd70f919c6a791985eeeff9abf302fe0625832))
* **ci:** clear clippy, rustfmt and the channel default-model test on main ([c81e439](https://github.com/gaogg521/dream-core/commit/c81e4391a488b39eb297db63911cfc3a3ac1abf4))
* **ci:** count the WeCom channel plugin and fold the enterprise admission check ([cbdc7c4](https://github.com/gaogg521/dream-core/commit/cbdc7c4f5cbc77d94e73b50872b2a2a4d895a1d0))
* **ci:** mark the retired deep-link schemes in the SSO tests as legacy ([2130198](https://github.com/gaogg521/dream-core/commit/2130198fafc5e8c8756dada08ad980b0065dd1a5))
* **container:** use One Work environment defaults and health checks ([760361d](https://github.com/gaogg521/dream-core/commit/760361df5449428460a4d4b9bf16cd75d07ac6d6))

## [0.1.89](https://github.com/gaogg521/dream-core/compare/v0.1.88...v0.1.89) (2026-10-16)


### Features

* **channel:** save WeCom bot adapter and SSO handoff fixes ([ec0f7e5](https://github.com/gaogg521/dream-core/commit/ec0f7e569de2bdc9555bbf04fcd56b4d8f61d4d2))
* **knowledge:** add authenticated intranet Office sessions and save callbacks ([f758692](https://github.com/gaogg521/dream-core/commit/f7586921a932cd3c458d1077748d3f4c9d90a277))


### Bug Fixes

* **knowledge:** seed the local embedding model cache without hf-hub symlinks ([835c292](https://github.com/gaogg521/dream-core/commit/835c2922f9e5ee054b132f53fe432fbfa03926ea))
* **release:** load ONNX Runtime at run time instead of linking it ([a2c67f8](https://github.com/gaogg521/dream-core/commit/a2c67f8f46bb69ee6266fdbf0187c8a6c783aeb4))
* **sso:** accept DingTalk dual codes and route WeCom browser QR login ([f3cc962](https://github.com/gaogg521/dream-core/commit/f3cc962306001e5c48b644bc591a4c3b45c504e6))
* **sso:** enrich WeCom and DingTalk enterprise profiles ([2418bbe](https://github.com/gaogg521/dream-core/commit/2418bbeb0b7ab1394bc9bdb17374ad7cdb02f958))
* **sso:** request DingTalk user profile delegated scope ([8d7666e](https://github.com/gaogg521/dream-core/commit/8d7666ea7b4beb8ee38a27f9487be575ccfaea28))


### Documentation

* **knowledge:** document Office acceptance and pending app wiring ([831ead1](https://github.com/gaogg521/dream-core/commit/831ead19da649718a86e65029707e150768d5735))
* ONNX Runtime dynamic loading — cause, design, verification ([237eb3f](https://github.com/gaogg521/dream-core/commit/237eb3f5a0ab244dec0b09848469c9a088c15280))

## [0.1.88](https://github.com/gaogg521/dream-core/compare/v0.1.87...v0.1.88) (2026-10-15)


### Features

* **knowledge:** add private and shared nested directories ([a91a4a7](https://github.com/gaogg521/dream-core/commit/a91a4a7470f20b561224bf91d527202bb8ce49d6))
* **knowledge:** index saved documents with a default local model ([4e0fc3e](https://github.com/gaogg521/dream-core/commit/4e0fc3eaa232b50d18d72b66018ae6b2b7858083))
* **knowledge:** retain original files with protected streaming ([1979cbd](https://github.com/gaogg521/dream-core/commit/1979cbd2bcc00ea69bbbeffe20087413035e8c76))
* **skills:** add ppt-studio deck engine as the default for new decks ([7668fd7](https://github.com/gaogg521/dream-core/commit/7668fd79248a566d70800e3f90734415d8d5fac7))
* **skills:** route new PowerPoint decks to ppt-studio by default ([1366cd7](https://github.com/gaogg521/dream-core/commit/1366cd7e2aca09f18dbde5ccdef2c568cb60bb88))


### Bug Fixes

* **ci:** add push_target to cron_e2e fixture and rustfmt rag_files ([4493a90](https://github.com/gaogg521/dream-core/commit/4493a9050f055e42ba6b9ab948f440fe8d9d6c38))
* **cron:** tell scheduled runs today's date and that delivery is automatic ([a8df08c](https://github.com/gaogg521/dream-core/commit/a8df08c9206e2707d61a028bc82f15b7c01df1e9))
* **knowledge:** align container C++ runtime for local embeddings ([5f9bbd9](https://github.com/gaogg521/dream-core/commit/5f9bbd94e9de381c303d6e3efd9a921a1c98c221))
* **knowledge:** invalidate stale retrieval on original replacement ([b1c8824](https://github.com/gaogg521/dream-core/commit/b1c882474e2b9276d787ff4aab7949eb4fb4e90b))
* **knowledge:** prefer saved content over stale search chunks ([00283a2](https://github.com/gaogg521/dream-core/commit/00283a20222c236664e0a0f5e4f3531b5c09c74f))
* **knowledge:** search authorized document titles and content ([1c9dee3](https://github.com/gaogg521/dream-core/commit/1c9dee38eb25d3ee406437662cc0f970c6a3deb1))
* **skills:** harden ppt-studio against real model output ([85307d8](https://github.com/gaogg521/dream-core/commit/85307d85d8fd128f7191a988bb7cf3bfd7a289b2))


### Documentation

* **knowledge:** record browser import and content search acceptance ([eee6281](https://github.com/gaogg521/dream-core/commit/eee62810eab7674a19200c6428a597a7fd2543f4))
* **knowledge:** record original reader acceptance and remaining gaps ([2404390](https://github.com/gaogg521/dream-core/commit/240439089584a14ff889a2a1ceb45d7d2c9250d4))

## [0.1.87](https://github.com/gaogg521/dream-core/compare/v0.1.86...v0.1.87) (2026-10-13)


### Bug Fixes

* **channel:** offer authorized WeChat/Telegram users as push targets before they chat ([f443584](https://github.com/gaogg521/dream-core/commit/f44358430061b774e83c6063e47cfb68cc3f637d))

## [0.1.86](https://github.com/gaogg521/dream-core/compare/v0.1.85...v0.1.86) (2026-10-13)


### Features

* **cron:** push a finished run's result to the owner's chat bot ([a607e5b](https://github.com/gaogg521/dream-core/commit/a607e5b185fdb66ba3beb644bdd9f090ea67a3ca))
* **devops:** let company members keep their own knowledge documents ([f3d63f7](https://github.com/gaogg521/dream-core/commit/f3d63f70febb4fb82e103d606d63d23b5d2d81c1))

## [0.1.85](https://github.com/gaogg521/dream-core/compare/v0.1.84...v0.1.85) (2026-10-13)


### Features

* **scene:** let a scene say how to turn a rough request into a real one ([7dad8ea](https://github.com/gaogg521/dream-core/commit/7dad8ea76866e06cbf4dea3cfe3416147d353955))

## [0.1.84](https://github.com/gaogg521/dream-core/compare/v0.1.83...v0.1.84) (2026-10-13)


### Features

* **employee:** open a chat with a digital employee on the member's machine ([8004d27](https://github.com/gaogg521/dream-core/commit/8004d272cccb1f65e304c211c63d32b160b55607))
* **employee:** schedule a digital employee with a task, and run it unattended ([5d4229a](https://github.com/gaogg521/dream-core/commit/5d4229a427d2497ea6a9e0a02faad30f27fa2fc6))
* **scene:** give a scene a prompt, and tell members which skills and MCP it grants ([19af41a](https://github.com/gaogg521/dream-core/commit/19af41a61d4b438d323f38e31fc163f6738f271d))

## [0.1.83](https://github.com/gaogg521/dream-core/compare/v0.1.82...v0.1.83) (2026-10-11)


### Features

* **platform:** add export watermark seeds and encrypted package key escrow ([f31d549](https://github.com/gaogg521/dream-core/commit/f31d549abecd745f05ac194a4fb64e6c4e042414))


### Bug Fixes

* **channel:** execute conversation card actions and serialize session turns ([c48225b](https://github.com/gaogg521/dream-core/commit/c48225b422633affef7b78b45894a4940bdfe109))
* **enterprise:** close MFA replay and authorization failure gaps ([9e75e57](https://github.com/gaogg521/dream-core/commit/9e75e57bb2b54dc285790fc239ae63ae29294126))
* **enterprise:** verify signed licenses at every entitlement boundary ([ae9c0a5](https://github.com/gaogg521/dream-core/commit/ae9c0a5a5eaa5e47ebb60ac59686c912964c1cf4))
* **lark:** acknowledge complete callback deliveries with SDK response format ([09b57bb](https://github.com/gaogg521/dream-core/commit/09b57bbdaef3d805946d41e87407e8f2f83b2b1c))
* **lark:** handle current card action event envelopes ([e73992d](https://github.com/gaogg521/dream-core/commit/e73992d5d51e45a325f2bcf41808c8da3d334d3e))
* **lark:** reuse regenerated cards and persist delivery deduplication ([4b56ad2](https://github.com/gaogg521/dream-core/commit/4b56ad20b8f7be315cb489aa5f8a07608cdf7c23))
* **memory:** reject ineffective grants on personal collections ([11a8e66](https://github.com/gaogg521/dream-core/commit/11a8e66f6d71a72aa77668eafc1e562caa937c73))
* **org:** reject invalid restore rows as client errors ([2222431](https://github.com/gaogg521/dream-core/commit/22224317079cb972291c8bf562adfe98fe43ce42))
* **sso:** align DingTalk and WeCom login and card protocols ([097f218](https://github.com/gaogg521/dream-core/commit/097f21855ff6cd7eb96e22c87f967d61a10d0929))
* **workflow:** restrict approval detail reads to requester or admin ([cc3abec](https://github.com/gaogg521/dream-core/commit/cc3abeca32d10e0dbe0074da4b5de3ceabd7f84b))

## [0.1.82](https://github.com/gaogg521/dream-core/compare/v0.1.81...v0.1.82) (2026-10-10)


### Features

* **conversation:** flatten the auto workspace layout ([498ab34](https://github.com/gaogg521/dream-core/commit/498ab341cc868bdfc50071f81bfba1f139545ef6))


### Bug Fixes

* allow scoped auditor reads and restrict member plan details ([e9b16eb](https://github.com/gaogg521/dream-core/commit/e9b16eb03ef3f857fd7698b4bd7dbbf121821688))
* **conversation:** tell the agent about folders attached to the project ([1e8ec59](https://github.com/gaogg521/dream-core/commit/1e8ec59527153ee4dbdeb96382252b618a90be4d))

## [0.1.81](https://github.com/gaogg521/dream-core/compare/v0.1.80...v0.1.81) (2026-10-10)


### Features

* **agent:** deliver mid-turn messages to the dream engine ([ae7fc99](https://github.com/gaogg521/dream-core/commit/ae7fc99876d7484245cfd26d578ed7fa8fe80394))
* **scm:** put a conversation folder under version control on request ([1627082](https://github.com/gaogg521/dream-core/commit/1627082f086207d59d53241100399b9b0d8e28dc))
* **team:** let the user steer a busy teammate mid-turn ([b9bdcc8](https://github.com/gaogg521/dream-core/commit/b9bdcc83aa5e9f8d17366b25d3223e11c1f9fa8a))


### Bug Fixes

* **auth:** keep the initial password out of logs; stronger password rules ([af52674](https://github.com/gaogg521/dream-core/commit/af526747c9dd8066504788d96cd2f09bc4b33a8a))
* **ci:** gate enterprise conversation revision checks ([7358e2e](https://github.com/gaogg521/dream-core/commit/7358e2e1dc34e553f54089eff3e2421145ae7dfb))
* **conversation:** report mid-turn support for dream conversations before the agent exists ([a91ff2f](https://github.com/gaogg521/dream-core/commit/a91ff2f14df2e791e578a9e40da02f045c4ceda5))
* **enterprise:** execute employee bindings with current resource permissions ([79e63d3](https://github.com/gaogg521/dream-core/commit/79e63d339c63f8c9ff54fef61223e762303a023d))
* **enterprise:** support online employee authoring and parallel market sync ([8e02519](https://github.com/gaogg521/dream-core/commit/8e025194cd07495442ede30377489805af842456))
* **enterprise:** validate functional flows and add signed online updates ([0fa7926](https://github.com/gaogg521/dream-core/commit/0fa7926971af7ef8a8d488abbca44f5b349849f3))
* **mfa:** stop mandatory MFA from locking every admin out ([52c6502](https://github.com/gaogg521/dream-core/commit/52c650202045fbd85567267d027b2692da8697fb))
* **scm:** keep the skill linker from adding a .gitignore after init ([549b020](https://github.com/gaogg521/dream-core/commit/549b020069ce5cb4ea3b92ba5f54c8e19160c56b))
* **security:** no credentialed CORS; encrypt SSO secrets; bind OAuth state ([60bd2a7](https://github.com/gaogg521/dream-core/commit/60bd2a7ae7f94fad5211f09ee98a4eb6f727ecf4))
* **sso:** bind SAML responses to initiating browser ([6aad14a](https://github.com/gaogg521/dream-core/commit/6aad14a5851553d24b376e94ef7de3699c364c70))


### Documentation

* note the 2026-10-09 security fixes in CLAUDE.md ([d3b0b69](https://github.com/gaogg521/dream-core/commit/d3b0b698b2a2d7e64f67ac0e3a6382efbbc6a3d5))
* **release:** say the Release workflow must be dispatched by hand ([944d26d](https://github.com/gaogg521/dream-core/commit/944d26dc44aa479848b74252d472b4eefadd7745))

## [0.1.80](https://github.com/gaogg521/dream-core/compare/v0.1.79...v0.1.80) (2026-10-08)


### Features

* **agent:** relay dream-engine AskUserQuestion to the question card ([5a72e93](https://github.com/gaogg521/dream-core/commit/5a72e936feb66e97ae224d6ae4388378d2e7bbe5))
* **devops:** probe a model channel with its stored credential ([0ba885a](https://github.com/gaogg521/dream-core/commit/0ba885a12c2ab8abeae5652b7b3fc81754025b01))


### Bug Fixes

* **agent:** key dream-engine question confirmations by request id ([d06b251](https://github.com/gaogg521/dream-core/commit/d06b2511458cd01d4a4b40cc15e14315f0dbc899))
* **billing:** re-attribute usage of members enrolled by the backfill ([b91235c](https://github.com/gaogg521/dream-core/commit/b91235cc98d32d15409247dd6ca1962bcb70b63f))
* **devops:** order RAG rebuild by an existing column ([43dab03](https://github.com/gaogg521/dream-core/commit/43dab03c64f7ccf668a48d225b865a8760da17a9))
* **employee,storage:** bind uploaded DreamEngine packs to a company channel; name S3 connection failures ([d06a43e](https://github.com/gaogg521/dream-core/commit/d06a43ee174df07647a695be167b6f59e3b0e170))
* **mfa:** serialize admin MFA rows as camelCase ([5243720](https://github.com/gaogg521/dream-core/commit/5243720fbf0be357ab5ebbf75bb206cb4d44a692))
* **org,app:** reject duplicate project-group names; log domain error codes ([b359b69](https://github.com/gaogg521/dream-core/commit/b359b69a3a0d2734393978ac47ab2e650ae93f2f))
* **org:** enroll admin-created members in their company ([d9963d4](https://github.com/gaogg521/dream-core/commit/d9963d41cb852e19c67b3e681f266cdfbc316c67))


### Documentation

* **ci:** say why enterprise-image.yml never ran for release-please tags ([0de5a02](https://github.com/gaogg521/dream-core/commit/0de5a028a31d7290adf96e57e9e2aeeec6f2ab77))

## [0.1.79](https://github.com/gaogg521/dream-core/compare/v0.1.78...v0.1.79) (2026-10-07)


### Bug Fixes

* **conversation:** clear a stale custom_workspace when rewriting the path ([33d0e66](https://github.com/gaogg521/dream-core/commit/33d0e66b44ad7669ca38cadce12647ff9d89be87))
* **conversation:** persist a re-provisioned workspace at build time ([03dca35](https://github.com/gaogg521/dream-core/commit/03dca354ad99691ecb971b4cbf8a25308b1efc45))
* **conversation:** re-provision a dead auto workspace when the chat is opened ([85f34de](https://github.com/gaogg521/dream-core/commit/85f34de119f4ab176d68fb242077528a2aca3763))
* **conversation:** recognise pre-conversations/ temp workspace layout ([209648f](https://github.com/gaogg521/dream-core/commit/209648ff76f0430ee7efde8082b5df2ed158ebec))
* **conversation:** recognise temp workspaces created under a previous work dir ([96b7940](https://github.com/gaogg521/dream-core/commit/96b7940a8f8a4e7af0e65506eee334d02d2297b6))
* **conversation:** recognise the `1one/workspaces/` workspace generation ([387ae04](https://github.com/gaogg521/dream-core/commit/387ae04c28e6ab9570dc36b8b872c3a8786478ad))
* **conversation:** reopen chats whose temp workspace root is gone ([5ca67dc](https://github.com/gaogg521/dream-core/commit/5ca67dc798d26cd372d6c31ebe293d8bb4f2b214))
* **stt:** build the smoke example against the current factory ([0038464](https://github.com/gaogg521/dream-core/commit/00384642f3da5df4a2b4b5c32fd32150626eb6d3))


### Code Refactoring

* **conversation:** keep one copy of the auto-workspace naming rule ([0e579c7](https://github.com/gaogg521/dream-core/commit/0e579c758ea5921709c2b6a3a51d1c607388cf5d))

## [0.1.78](https://github.com/gaogg521/dream-core/compare/v0.1.77...v0.1.78) (2026-09-30)


### Features

* **auth:** add revocable webui device sessions ([6bf1c3e](https://github.com/gaogg521/dream-core/commit/6bf1c3e3dc86216f7fb97b7d348bfa0109444338))
* **stt:** add hosted default provider (mode D), remove Deepgram ([764e082](https://github.com/gaogg521/dream-core/commit/764e08249ebe710254f95f9acc6e1dae5e0906a8))
* **stt:** connect hosted speech to realtime broker ([56a1bec](https://github.com/gaogg521/dream-core/commit/56a1bec857122ebb6cfd7ab5f3cd1c83088c2efc))
* **stt:** resolve configured audio providers ([32762e1](https://github.com/gaogg521/dream-core/commit/32762e14de8dcf7616698a8767503e2641bb4fa5))


### Bug Fixes

* **agents:** brand 1one cli avatar ([63a1327](https://github.com/gaogg521/dream-core/commit/63a132715735e14b0e4fb0bb10fde76f7b7d77c9))
* **agents:** use supplied cli avatar ([bbe73cc](https://github.com/gaogg521/dream-core/commit/bbe73cc88a7d79371020255c4c5eec5d166ce8fe))
* **stt:** allow empty API key for custom OpenAI-compatible endpoints ([40d3aaa](https://github.com/gaogg521/dream-core/commit/40d3aaa8f8ba4632ba4c09ceedda6457e22076ec))
* **stt:** resolve configs naming a removed speech source to the hosted default ([fe91954](https://github.com/gaogg521/dream-core/commit/fe91954cfc55a2323e6c63b4246148697e272db7))
* **trial:** recover entitlement after local data reset ([9d98ca6](https://github.com/gaogg521/dream-core/commit/9d98ca6350dbaf5aafbd2c9379a4813275796475))

## [0.1.77](https://github.com/gaogg521/dream-core/compare/v0.1.76...v0.1.77) (2026-09-27)


### Bug Fixes

* **provider:** mirror the broker's grant/paid balance split ([4b26bc3](https://github.com/gaogg521/dream-core/commit/4b26bc34ce76ac53905188bff041f91a7726c3fa))

## [0.1.76](https://github.com/gaogg521/dream-core/compare/v0.1.75...v0.1.76) (2026-09-27)


### Bug Fixes

* **system:** mirror the broker's topup_price_markup field ([96d2b08](https://github.com/gaogg521/dream-core/commit/96d2b08a1d2d24e727959e4e7347fe9eba6f0501))

## [0.1.75](https://github.com/gaogg521/dream-core/compare/v0.1.74...v0.1.75) (2026-09-26)


### Features

* **ai-agent,api-types:** let a per-model setting pin the max-tokens field name ([353cf2a](https://github.com/gaogg521/dream-core/commit/353cf2a302046dff592d6e438ea2440a80868503))
* **ai-agent,devops,app:** attribute model-proxy usage to the conversation the client ran ([4d14f4f](https://github.com/gaogg521/dream-core/commit/4d14f4ff3c6553f867972546a305b2fc0edb694f))
* **ai-agent,system,app:** enforce the company's policy on the path the product actually uses ([e9f62ef](https://github.com/gaogg521/dream-core/commit/e9f62ef8c6b186f33bffe4ddc295d723e0e2b44f))
* **ai-agent:** feed the context meter while the turn is still running ([252ca17](https://github.com/gaogg521/dream-core/commit/252ca17da6531a1023eb361eb278486583854594))
* **app:** AppServices.db + DREAM_DATABASE_URL wiring; agent-audit via repo (P3-3 phase 3 complete) ([db69d98](https://github.com/gaogg521/dream-core/commit/db69d98ff2248ed0a6da5bc10c97e41f57fec8b4))
* **app:** wire proxy-usage recorder and conversation repo into platform/billing (P1-2/P2-2/P2-3) ([5fae9b1](https://github.com/gaogg521/dream-core/commit/5fae9b12ff70b042a12f05feee7772459d9301b7))
* **auth:** bootstrap a random initial admin password on non-local first boot ([cda9980](https://github.com/gaogg521/dream-core/commit/cda99802cd8138f2b0edd1f78ab0700541092b8f))
* **auth:** scope platform and devops role guards ([d0a254d](https://github.com/gaogg521/dream-core/commit/d0a254d812a38d250f25658d3109ff9e0d2ce7cd))
* **auth:** wire open-integration API keys into the auth middleware (E5 item 4) ([7e1b182](https://github.com/gaogg521/dream-core/commit/7e1b182a96acb5b6b7846956d030f03a84f2e435))
* **auth:** 登录二次认证（MFA · TOTP）全链路 ([50d5b28](https://github.com/gaogg521/dream-core/commit/50d5b281e676b1166eb134f2f0c1116e698c9c61))
* **backup:** encrypt archives with a passphrase, and keep this machine's key ([0f86065](https://github.com/gaogg521/dream-core/commit/0f860656c46ec08fd4fcc5a8b31e084a5eed31cf))
* **billing,conversation,devops:** channel-attributed usage and DLP aggregation for data reports (P1-4) ([bddc399](https://github.com/gaogg521/dream-core/commit/bddc399bc2e3fd319dde953e83c8698b1ee1009a))
* **billing,conversation:** enterprise report with latency capture (P1-3) ([05691d3](https://github.com/gaogg521/dream-core/commit/05691d31e4cc8482a6b508ca7958c31cafbaa1ea))
* **billing:** bind offline licenses to customer requests ([71f4b64](https://github.com/gaogg521/dream-core/commit/71f4b6428ebf322f79e7f171be66aae6ed6587b4))
* **billing:** bind request-bound licenses to a random per-deployment fingerprint ([5d532dd](https://github.com/gaogg521/dream-core/commit/5d532dd82aefe25aba6b23269cf84fe238e8acb5))
* **billing:** client usage endpoint + admin conversation audit with per-read trail (P2-1/P2-3) ([d1f7b57](https://github.com/gaogg521/dream-core/commit/d1f7b57c3a82eebe428a4fe63114e5a0b2ac8dea))
* **billing:** per-call detail fields + per-key usage (cache/request-id/ip) ([6678d99](https://github.com/gaogg521/dream-core/commit/6678d994f9fdceb08f58fd45f3920c1e5873daa2))
* **billing:** per-call LLM trace with hot-path capture and retention purge (P2-5) ([5c90c92](https://github.com/gaogg521/dream-core/commit/5c90c9243bb66d11102239221af9938cfb26ab8e))
* **billing:** per-page license module authorization on the governance gate (P1-10) ([264c6ef](https://github.com/gaogg521/dream-core/commit/264c6ef9fcb0faee2ba14ae4cff67b3396a85994))
* **builtin-skills:** flat-filled icons that say what each skill does ([fb25560](https://github.com/gaogg521/dream-core/commit/fb25560b4a7ac073a89c96ae37fc123023f3fe2d))
* **conversation,ai-agent:** user-imported skills join the always-on set ([3772015](https://github.com/gaogg521/dream-core/commit/3772015fbe145789df21e8b65e818af0ff33df7b))
* **conversation,memory:** wire the P2-2 memory pipeline (extract + inject) ([68cfc6e](https://github.com/gaogg521/dream-core/commit/68cfc6e0640adabab4c3c7ba21167e22decb3381))
* **conversation:** cross-session @@ delivery, session CLI, and connector sync ([f7e5262](https://github.com/gaogg521/dream-core/commit/f7e526228bdc046b2dee54b22eb22baa8564f5e2))
* **conversation:** sink the pre-send policy gate into ConversationService (T3) ([7c412e1](https://github.com/gaogg521/dream-core/commit/7c412e1b566d1d31d9a2ddd28f11b92221b7a8a4))
* **db:** add parallel PostgreSQL scaffold for enterprise deployment (E-PG first slice) ([60dcecb](https://github.com/gaogg521/dream-core/commit/60dcecb3c4b3c85ab8d960aba28ace0df1f53023))
* **db:** P3-3 phase 1 — DbPool enum + MySQL backend infrastructure ([6335ac8](https://github.com/gaogg521/dream-core/commit/6335ac8cb0b89356c18df03f8a08e23fb4009c7a))
* **db:** P3-3 phase 2 — all 9 enterprise crates run MySQL migrations ([0512d43](https://github.com/gaogg521/dream-core/commit/0512d43dff282f7a94ad859c73d0ddecc78e842b))
* **devops,employee:** content categories/tags/origin/publish state (P1-1 round 1) ([7d8b63e](https://github.com/gaogg521/dream-core/commit/7d8b63e381f166116eecf2504fc1f6b9f41fb90c))
* **devops,extension:** inline enterprise category/tags into skill registry and materialize into SKILL.md frontmatter ([5505e67](https://github.com/gaogg521/dream-core/commit/5505e678a557e7592653a1278cd9b778b43c960a))
* **devops,platform:** config vault consumption — expand {{config.*}} on team-sync (P1-5) ([5c23e19](https://github.com/gaogg521/dream-core/commit/5c23e190362d5bbf9463c8ac6dc9018c12bb836d))
* **devops:** API asset registry — OpenAPI/Swagger import published as real agent skills (P1-6) ([b304476](https://github.com/gaogg521/dream-core/commit/b304476ed48478c7534df341b9f4f3e369a1cdf8))
* **devops:** bundled embedding endpoint via env fallback (P3-2) ([ff1b0ac](https://github.com/gaogg521/dream-core/commit/ff1b0acd98c4053506ae030827f29286d1493e9a))
* **devops:** hand-authored API assets (migration 017) ([f31ba41](https://github.com/gaogg521/dream-core/commit/f31ba417993911610142efc9798bc28c20c19cf6))
* **devops:** let a hand-authored API asset declare its operations ([1ac231a](https://github.com/gaogg521/dream-core/commit/1ac231ac61057c38e59a57b368a0c920c6e2e1fd))
* **devops:** meter model-proxy usage server-side (P1-2) ([12bd87c](https://github.com/gaogg521/dream-core/commit/12bd87c514d4159ce1ff15d19397b66a7f50d596))
* **devops:** per-model protocol overrides on a company model channel ([fdae47c](https://github.com/gaogg521/dream-core/commit/fdae47c4019fb5dbbb68f4ba72dc9cd3cf15f4cb))
* **devops:** remote content market — admin-curated sources synced into the registries (P1-1 round 2) ([3257660](https://github.com/gaogg521/dream-core/commit/32576600082cff74a42fcfc2d3794559ba511ca7))
* **dream-engine:** default to a 1M context window and compact at 80% ([4d3e985](https://github.com/gaogg521/dream-core/commit/4d3e98537cc90cca602812700b7382aea09e8e49))
* **employee:** add resource-authorization matrix for digital employees ([f8e0c28](https://github.com/gaogg521/dream-core/commit/f8e0c28716eb35c54b2d0838196469804231938a))
* **employee:** pre-seeded digital-employee catalog with admin instantiation (P1-2) ([7724618](https://github.com/gaogg521/dream-core/commit/77246189af964625816778cf62f08bdc81d04152))
* **employee:** team-sync endpoint for enterprise-distributed employees (P1-3) ([c680a0d](https://github.com/gaogg521/dream-core/commit/c680a0d126ed040f9a0be23be29878dca0ca315b))
* **enterprise:** add config-set governance and API-asset MCP publish ([3e5cca4](https://github.com/gaogg521/dream-core/commit/3e5cca4b439eef144a5b1f5edc515ab4aab5f27f))
* **enterprise:** add dreamcore-admin governance-plane binary ([78c3c0b](https://github.com/gaogg521/dream-core/commit/78c3c0b0c5ba5fb08597d9a1ba32de1118f40c20))
* **enterprise:** add knowledge as a grantable resource type (E5 item 6, partial) ([777e238](https://github.com/gaogg521/dream-core/commit/777e238569a2f45eae9ac7e46f7e5a4de0b084c4))
* **enterprise:** add open-integration API keys (E5 item 4) ([164ab3c](https://github.com/gaogg521/dream-core/commit/164ab3caba0d88b931230739952128566cdfc2df))
* **enterprise:** add resource packs, scan policy, and same-origin admin ([c903368](https://github.com/gaogg521/dream-core/commit/c903368d207dccb30739091a0c3c77c1bc045ebe))
* **enterprise:** add resource-authorization matrix storage (E5) ([7fbb87c](https://github.com/gaogg521/dream-core/commit/7fbb87cb1dbd31f7cd1c6a86d7000da6b5d42924))
* **enterprise:** add scene management (E5 item 2) ([4e6205a](https://github.com/gaogg521/dream-core/commit/4e6205a53b3ac7f62ad82426f2758e098d2dbedf))
* **enterprise:** add security policy baseline (E5 item 3) ([a822944](https://github.com/gaogg521/dream-core/commit/a8229445a8e4a769e0d444c6bf2a3b52ec8d9321))
* **enterprise:** add usage-event trace and agent-session views (E5 item 5, partial) ([8ba2603](https://github.com/gaogg521/dream-core/commit/8ba2603560445d8c9bbe1eb10facee475f5f3468))
* **enterprise:** close fingerprint and embedding contract gaps ([78c9964](https://github.com/gaogg521/dream-core/commit/78c9964af39e109f4db8d5c6a366d592aa80e306))
* **enterprise:** enforce destructive-command and network-fetch policy on tool calls ([ccb853a](https://github.com/gaogg521/dream-core/commit/ccb853ab85e86e0853bfe0d449e7f94a68d5e23e))
* **enterprise:** enforce E4 per-module license authorization on the governance plane ([eef2e0e](https://github.com/gaogg521/dream-core/commit/eef2e0ea91504946c9a0831c0c3f80926535f33e))
* **enterprise:** enforce security policy send-rate limits (E5 item 3, partial) ([98bc323](https://github.com/gaogg521/dream-core/commit/98bc323c590ecac6431bd583df40d0b0ad9b3f0f))
* **enterprise:** expand LicensePayload for quotas and module authorization (E4) ([d6e73d0](https://github.com/gaogg521/dream-core/commit/d6e73d0db061e7ca112ffbc90779716a4a71a8d9))
* **enterprise:** expose session details and model channel lookup ([8c56287](https://github.com/gaogg521/dream-core/commit/8c562879694e2302171e65bc351c9d6df61de942))
* **enterprise:** gate the governance plane behind a cargo feature ([89c30e0](https://github.com/gaogg521/dream-core/commit/89c30e01328c7e151ed00bfaad43820777d3e1bd))
* **enterprise:** ingest MCP zip uploads and nested employee skill.zip ([a84c359](https://github.com/gaogg521/dream-core/commit/a84c3591b2c0b2dd4b3a89d269061ad5c0badfc7))
* **enterprise:** make resource grants actually reach the registries ([67e84cd](https://github.com/gaogg521/dream-core/commit/67e84cd95fc538a8b0512bd84452e69ff85f1190))
* **enterprise:** persist editable resource identities ([6bc7500](https://github.com/gaogg521/dream-core/commit/6bc75000924d22062c7a0ec15e465ebd61483ce2))
* **grants:** fold employee grants into the resource matrix (plan A) ([a3afb16](https://github.com/gaogg521/dream-core/commit/a3afb1695815d8f5eb832a24e0cafc0deca5dcec))
* **license:** fail closed on unofficial paid tiers ([16570b3](https://github.com/gaogg521/dream-core/commit/16570b33f646a1921d14834b947c22a428cec3fd))
* **market-sync,audit:** resolve manifest categories; audit latency + result ([9010533](https://github.com/gaogg521/dream-core/commit/90105339cc3b2747eb760b064fd66950ce8e89dc))
* **matrix:** let a tenant read the resource matrix as a whitelist ([5182c6d](https://github.com/gaogg521/dream-core/commit/5182c6da8c6846525efb93c7efaf9addb48aebce))
* **memory:** LLM turn extractor (§A.6 方案L) + per-turn prompt injection (§B.4 完整版) ([f07a396](https://github.com/gaogg521/dream-core/commit/f07a396c45d392ecc1f7833e1eaf9b7428f4e45e))
* **memory:** member-facing memory management + recall opt-out (plan B) ([c9faeb0](https://github.com/gaogg521/dream-core/commit/c9faeb001562cd21852b4b0349629304db9683ce))
* **memory:** tenant-wide grant listing ([e8c9b20](https://github.com/gaogg521/dream-core/commit/e8c9b2012e88e68a30e32f7e351a9b0765ae5328))
* **memory:** three-tier memory collections with refinement jobs and read/write grants (P2-2) ([8a26708](https://github.com/gaogg521/dream-core/commit/8a2670859d3ec3aace4f1dbf0754f02070485441))
* **model-proxy:** SigV4 re-sign Bedrock channels server-side ([ff25373](https://github.com/gaogg521/dream-core/commit/ff253731e87c6927a9a5d0b01716fb3e5833d73d))
* **ocr:** give dream-engine sessions on-device OCR for image reading ([5d385a1](https://github.com/gaogg521/dream-core/commit/5d385a145621c7403bde751ac673b212cf70c29c))
* **org,workflow:** runtime-node control plane — access approval, visibility, and a node_access task kind (P1-7) ([6c6afe1](https://github.com/gaogg521/dream-core/commit/6c6afe13766f0821a29157595a2cf2ba234977c2))
* **org:** add scoped enterprise administrator roles ([bb4152c](https://github.com/gaogg521/dream-core/commit/bb4152c57696e1db4f4d3a84c8e3bcb282334415))
* **org:** admin-provisioned member accounts (POST /api/one/admin/users) ([cc6d9a7](https://github.com/gaogg521/dream-core/commit/cc6d9a7e6a86dedc9d384da671db414753eacf4a))
* **org:** let system admins reset member passwords ([22ac405](https://github.com/gaogg521/dream-core/commit/22ac405a33ce07c7dcc6b7fa8bd4b362b09e0db0))
* **platform,conversation:** point-to-point conversation sharing and snapshot import ([5372d80](https://github.com/gaogg521/dream-core/commit/5372d803e9ed68b941058f95bb3bc5937b2ecf8f))
* **platform:** builtin scene grant packages seeded with sticky semantics (P1-11) ([b11c4f7](https://github.com/gaogg521/dream-core/commit/b11c4f7ee65f7a21f2da8a4d9ffb29756271dc1d))
* **platform:** config vault — named config sets, write-only sensitive values, live reference counts (P1-5) ([fe1b5e8](https://github.com/gaogg521/dream-core/commit/fe1b5e8476b95b3417e38fdb68495f3d70b66d6a))
* **platform:** enterprise object storage (文件管理) ([8354682](https://github.com/gaogg521/dream-core/commit/835468276ea0118e4c764ed6e1683f47201fc25e))
* **platform:** enterprise oversight view for member IM bot channels ([a1694e5](https://github.com/gaogg521/dream-core/commit/a1694e5a9f5505d77604b9d5c8384dde4691b45b))
* **platform:** in-app notifications with broadcast, targeted sends, and read state (P2-3) ([5659f72](https://github.com/gaogg521/dream-core/commit/5659f72b3d4d216747939ff94a984be1958a1793))
* **platform:** member-side GET /api/one/org/scenes (E5 §4.1) ([688951e](https://github.com/gaogg521/dream-core/commit/688951eac731b3e0a7c92b7b3641b85994b41139))
* **platform:** named security-policy templates with scope bindings and explicit apply (P1-8) ([5677eed](https://github.com/gaogg521/dream-core/commit/5677eed5f3be2d0f6dcf18d3274f1d3a8dde70e3))
* **platform:** per-tenant conversation sharing, off/tenant/enterprise (P2-2) ([f03bc30](https://github.com/gaogg521/dream-core/commit/f03bc302d26a31ac9acb15aa88d1bb629f6957c4))
* **platform:** personal file vault with freeze, quota, usage, and ledger-vs-disk reconciliation (P2-4) ([9df46a8](https://github.com/gaogg521/dream-core/commit/9df46a89f5102a3f09947e2569d54dfa7dc85a9a))
* **platform:** storage is protocol-pluggable; add a WebDAV/NAS driver ([3ad6f71](https://github.com/gaogg521/dream-core/commit/3ad6f712e73709cc1767bd31429b464c4fae1c59))
* **platform:** wire HTTP probes, SMTP, IM pipelines, console settings ([dbfd28d](https://github.com/gaogg521/dream-core/commit/dbfd28d66324a56880441e44bf982bcb91dd567a))
* **providers:** add trial-key relay endpoint for OpenRouter one-click trial ([da831e8](https://github.com/gaogg521/dream-core/commit/da831e8a7a6e6697d2fdbd110c22f08737924c75))
* **providers:** wire Ollama into agent factory and model fetcher ([52dff94](https://github.com/gaogg521/dream-core/commit/52dff94af90a2dd62877dd48821741a5931cdafb))
* **scm:** enumerate a repository's linked worktrees during discovery ([bb31ffe](https://github.com/gaogg521/dream-core/commit/bb31ffef6333c7ef358adb6ec7c27d98c554a93b))
* **skills:** bundle 91 more built-in skills ([7ff14c1](https://github.com/gaogg521/dream-core/commit/7ff14c14cccbdb0e0bcb9a6cf570a84ef8633dd5))
* **skills:** display names and icons for imported skills ([0476ef7](https://github.com/gaogg521/dream-core/commit/0476ef7cd72e042bd71993e8af7afe5f6dac00da))
* **skills:** gitignore materialized native skills inside git work trees ([58972bb](https://github.com/gaogg521/dream-core/commit/58972bb9bb5852f2e5d1f9a07d62ba347733b23e))
* **sso:** add SCIM 2.0 inbound Users and Groups provisioning ([ff94c3f](https://github.com/gaogg521/dream-core/commit/ff94c3fe81c1b293d468ca66c0899704427770cc))
* **sso:** add signed SAML service-provider login ([9b93f7a](https://github.com/gaogg521/dream-core/commit/9b93f7a8c0621a0db63074382118a7cf9412994b))
* **sso:** allow the dream:// deep-link schemes ([a25c37b](https://github.com/gaogg521/dream-core/commit/a25c37bf5208963ae85890826c1f0e20ec5560cd))
* **sso:** place SSO logins into a project group so policies reach them ([283847f](https://github.com/gaogg521/dream-core/commit/283847f69d113145489d6e4ff9f04bc204dea821))
* **sso:** report which secret fields hold a stored value ([0e76819](https://github.com/gaogg521/dream-core/commit/0e7681927ff7b46fb0ff9e1406d34c23bd64281b))
* **sso:** verify OIDC id_token signatures against JWKS ([cfc4295](https://github.com/gaogg521/dream-core/commit/cfc429565f52223c4c9295fe4f76fbc0e837ba41))
* **system,app,workflow:** terminal-tool approval reaches the desktop client over a company-server channel ([f42e49c](https://github.com/gaogg521/dream-core/commit/f42e49c6ade753f9a84269655d8fb909d183cf5f))
* **system,app:** the personal build enforces the company policy it is handed ([744fe13](https://github.com/gaogg521/dream-core/commit/744fe13a020d2c2ce97b29a2889da7f0cf478633))
* **system:** add GET /api/model-platforms as the canonical preset source ([5e02cba](https://github.com/gaogg521/dream-core/commit/5e02cba54cdc26b5b3322f92cc826aca1d31c69a))
* **system:** add paste-key usage query proxy ([719858b](https://github.com/gaogg521/dream-core/commit/719858bb8597271051045735297d8ec287cf3163))
* **system:** add personal-edition backup and restore ([2360e70](https://github.com/gaogg521/dream-core/commit/2360e7026b0e87604d34a095e1d6c8b5f7742548))
* **system:** relay Baoyun mode-A real-money top-up orders (dream-core side) ([9bd2aae](https://github.com/gaogg521/dream-core/commit/9bd2aaeda971b80050362f3692e5f11cf33e78f3))
* **system:** relay metered-proxy (mode B) trial access to the broker ([2186cdc](https://github.com/gaogg521/dream-core/commit/2186cdc49e064867f8d425039c7806153159cf0b))
* **system:** thread vendor through trial-key endpoints for mode A ([63f5018](https://github.com/gaogg521/dream-core/commit/63f50182b0e17873380fd69681e717df1753012d))
* **team:** let stop clear the idle backlog and re-sync the team ([72bb713](https://github.com/gaogg521/dream-core/commit/72bb7139711a86b492d03b9893819d00c2abd10e))
* **trial:** relay the issuing platform, add a quota read ([1d1b4d8](https://github.com/gaogg521/dream-core/commit/1d1b4d8029e6031d22d9f61c8618457500518bb9))
* **workflow:** approval workflow subsystem with blocking terminal-tool approvals (P2-1) ([8951cbe](https://github.com/gaogg521/dream-core/commit/8951cbec07606adc729656a077623dd197b620b6))


### Bug Fixes

* **agent:** bound a turn that is not converging ([0c564c5](https://github.com/gaogg521/dream-core/commit/0c564c5f89c83c4cca59d4a0310ccfe7ab1f4b18))
* **ai-agent:** drop a unix-gated import nothing in that module used ([74bf5dd](https://github.com/gaogg521/dream-core/commit/74bf5dd97a70bcbf42217bace588518e936945e1))
* **api-types:** deserialize_send_message_full used snake_case keys ([5ab58b0](https://github.com/gaogg521/dream-core/commit/5ab58b06a9ba31b35ba82f8f26c3aec89bb88c45))
* **api-types:** stop dropping the per-resolution media prices the client sends ([d1d4850](https://github.com/gaogg521/dream-core/commit/d1d485090094bb1da0b80418466eaff961c1c93e))
* **app,extension:** get the workspace back under -D warnings ([64d9567](https://github.com/gaogg521/dream-core/commit/64d95675e88d9886a1080929b6a447dd3673cf9a))
* **app:** let the browser read Content-Disposition on cross-origin downloads ([51cf434](https://github.com/gaogg521/dream-core/commit/51cf434f2b001bc22f71ee3d7a5947e777627019))
* **app:** migrate the data names before the instance guard, not after ([a4bfe9e](https://github.com/gaogg521/dream-core/commit/a4bfe9eb6d5ac71a4f8f3ba146dc20c3592c42aa))
* **auth:** exempt SAML ACS from CSRF double-submit ([5e29ce6](https://github.com/gaogg521/dream-core/commit/5e29ce67f91ee9033622cdc53de8079830a556e7))
* **auth:** scope password-change session revocation ([da093de](https://github.com/gaogg521/dream-core/commit/da093dec11a6a44994468089a9f573feb9777f75))
* **auth:** stop the session cookie from outliving the JWT inside it ([83b7d5a](https://github.com/gaogg521/dream-core/commit/83b7d5a9038f219a85886dff65a73593ea7e71c5))
* **backup:** a colliding remap must not take the whole restore down with it ([595530c](https://github.com/gaogg521/dream-core/commit/595530cbbf9b1a8c5a932ada1790f0cd56345579))
* **backup:** let a backup restore onto a machine that has none of this data ([c1b68da](https://github.com/gaogg521/dream-core/commit/c1b68da49e3818899bbe07d9e2d2fd74dca5324e))
* **backup:** move local references onto the row a merge replaced ([ae7384a](https://github.com/gaogg521/dream-core/commit/ae7384a6f50cdf663b0b5fe191c77a3e3e048a4d))
* **backup:** run the restore merge on one pooled connection ([0e0f7cc](https://github.com/gaogg521/dream-core/commit/0e0f7cc3b78c86d64be15f7796958fc87c38f5b0))
* **backup:** tell the client an archive is actually encrypted ([ee7914d](https://github.com/gaogg521/dream-core/commit/ee7914dc6d40c0c17e709945547c8ca2597aaad3))
* **billing:** file audit rows under the audited member's tenant, not a SQL sentinel ([d57cd7f](https://github.com/gaogg521/dream-core/commit/d57cd7f1e59a8b4d64b1e24b459464d47f36ae70))
* **billing:** scope a project-group admin's audit to their own group ([d145217](https://github.com/gaogg521/dream-core/commit/d145217236e3b0fa168fb845079c73a88f865859))
* **billing:** use day_bucket_expr for enterprise-report latency trend on MySQL ([341ea12](https://github.com/gaogg521/dream-core/commit/341ea1241daa37b54a08dbd17088107276523d44))
* **brand-residue:** mark the legacy aionui-browser MCP alias as deliberate ([b1b0be1](https://github.com/gaogg521/dream-core/commit/b1b0be189e1f584eead81f43152443fc56c1924e))
* **brand:** restore the compat layers the brand sweep removed, and guard them ([d01d2cb](https://github.com/gaogg521/dream-core/commit/d01d2cbe8f5c753d7fdeff1670351199b029d355))
* **brand:** retire the previous-generation name `1One Work` in dream-core ([eaf650b](https://github.com/gaogg521/dream-core/commit/eaf650b72f1718476f624e2e0773dfdfa4d2a685))
* **build:** forward cargo flags and fix stale aioncore.exe binary name ([1a15467](https://github.com/gaogg521/dream-core/commit/1a15467b5458b9fea4958038302f6778cc77886b))
* **builtin-skills:** a bare geometry number is EMU, and it wrecks the whole deck ([95840f1](https://github.com/gaogg521/dream-core/commit/95840f156eafad44c1bb96ca7d54040a28b8ad60))
* **builtin-skills:** the officecli QA loop had no reachable exit ([00a2be3](https://github.com/gaogg521/dream-core/commit/00a2be3cf63461f34075ba36a6c83dd2529cf6f7))
* **capability:** let Agnes 3.0 Flash read images with its own eyes ([ff141b1](https://github.com/gaogg521/dream-core/commit/ff141b18db5a95b346518e5ec7575fd526a53783))
* **channel:** stop advertising a WeCom channel that has no implementation ([d074c8f](https://github.com/gaogg521/dream-core/commit/d074c8f262e94018acb3a9dd1cb34b4d24918f82))
* **ci:** collapse the nested lets in SCIM offboard for the enterprise clippy gate ([a26dbe9](https://github.com/gaogg521/dream-core/commit/a26dbe93eb48db0dfd7a5dd452374191eb5f33f0))
* **ci:** make main green again ahead of the one.5 release tag ([bb4fb87](https://github.com/gaogg521/dream-core/commit/bb4fb8743fe3eb519a10efcdfdf8c612a0d6128a))
* **ci:** normalize Cargo.toml line endings so release-please can parse them ([a9a1c70](https://github.com/gaogg521/dream-core/commit/a9a1c70504bde4185e7345d08c6e31f69a1b709d))
* **ci:** point the migration immutability check at the real migration dirs ([#4](https://github.com/gaogg521/dream-core/issues/4)) ([00a2194](https://github.com/gaogg521/dream-core/commit/00a219412866a00b60f3cc4451894dad59d4935b))
* **ci:** the test-compile break and clippy lints that kept main red ([2e8b759](https://github.com/gaogg521/dream-core/commit/2e8b759dfe5391bbe134eaa22781ffad3093740d))
* **ci:** track Cargo.lock so CI checkouts have it ([03f19c7](https://github.com/gaogg521/dream-core/commit/03f19c707e1f4ef054716bdc6606c9855f200b3a))
* **ci:** unbreak cargo test --no-run under CI's -D warnings ([e4be745](https://github.com/gaogg521/dream-core/commit/e4be74592b7dcafa27a99d8e794e41d0c1b7e13e))
* **claude:** apply model selection in-band so it matches the claude CLI ([dd1f5a3](https://github.com/gaogg521/dream-core/commit/dd1f5a3506c39a14b00526aa5cfb46b49479f12d))
* **common:** drop an unused import that CI's -D warnings rejects ([2c907b2](https://github.com/gaogg521/dream-core/commit/2c907b25852569c68b813749b84fff95b22e4b87))
* **common:** rename the pre-rebrand data files instead of aliasing them forever ([c85af6a](https://github.com/gaogg521/dream-core/commit/c85af6ad71be057032f130c41c0c4fe663c8bd44))
* **conversation:** enforce the model allowlist at the point the turn's model is known ([05d9ac5](https://github.com/gaogg521/dream-core/commit/05d9ac51f39fc60d6f9b8c66e979f7afccf0e50b))
* **db:** corrupted-database rebuild could never succeed on Windows ([7a561f3](https://github.com/gaogg521/dream-core/commit/7a561f3f4ddeaa04765d25bfcfa93829956d2824))
* **db:** encrypt MCP transport config and OAuth tokens at rest ([3c372e4](https://github.com/gaogg521/dream-core/commit/3c372e4cdca31bfd7d07eaf38c1a6bf211c454a2))
* **db:** MySQL-gated test repairs + DbTx fetch helpers (post first green run) ([bac4a8a](https://github.com/gaogg521/dream-core/commit/bac4a8aed6c6795e41d328a32f18f2c254c86a1f))
* **db:** register mfa_policy in the adoption gate ([143b635](https://github.com/gaogg521/dream-core/commit/143b635384cba38affe2c4cf36c8c5221f1d6bd0))
* **db:** repair MySQL dialect bugs found in P3-3 independent review ([8b3341e](https://github.com/gaogg521/dream-core/commit/8b3341e4fb9aa1702f416a1ec6b134b8930bb8b8))
* **db:** restore mysql testing harness parked by release build; add dream-core-db dep to devops ([f91c73b](https://github.com/gaogg521/dream-core/commit/f91c73bf755234966a42362c44907ce5e1bdd688))
* **devops,app:** the model proxy writes the per-call trace it was already metering ([079a8ee](https://github.com/gaogg521/dream-core/commit/079a8ee74d35827386a20d3e527975bb11d34c84))
* **devops,employee,platform,memory,billing:** a blocked runtime node must actually stop syncing team resources ([1fe4114](https://github.com/gaogg521/dream-core/commit/1fe4114f730e857cc82d462a9298f276ac787ca6))
* **devops:** break the created_at tie so "newest first" is actually newest ([0b05a72](https://github.com/gaogg521/dream-core/commit/0b05a72e50ae68437a7f594076cd7ebcb369381f))
* **dream-engine:** report usage on cancelled turns and answer GET /usage ([e4d2279](https://github.com/gaogg521/dream-core/commit/e4d22790089d2f9e6bbf40e5e4f9ed51f59b7ca7))
* **dream-engine:** 上报每轮 token 用量，上下文指示器不再对 dream 会话空白 ([8d3e8bc](https://github.com/gaogg521/dream-core/commit/8d3e8bc270d796aed70193936bbafc0be25d76ab))
* **enterprise:** auto-provision a default enterprise on first run ([ce3b505](https://github.com/gaogg521/dream-core/commit/ce3b505762ec8b942082207942a04113674ca902))
* **enterprise:** close 10 defects found auditing the policy-enforcement wiring ([b51b970](https://github.com/gaogg521/dream-core/commit/b51b97052588a31e339babb97051115a5d264d14))
* **enterprise:** let the workbench survive a silent policy plane ([a2d371d](https://github.com/gaogg521/dream-core/commit/a2d371db37bcd988e325060db49fcc0149912885))
* **enterprise:** make blocking a runtime node enforcing, not advisory ([4418253](https://github.com/gaogg521/dream-core/commit/441825355e975f0fe3e19d3358b607c313f93632))
* **enterprise:** reject employee grants instead of silently no-oping ([8ff2cb8](https://github.com/gaogg521/dream-core/commit/8ff2cb8077392c5fd5aaaef862fd87c2b37de8b3))
* **errors:** classify a spent key allowance as its own code, without leaking the upstream text ([80dd6db](https://github.com/gaogg521/dream-core/commit/80dd6db1b64964179638c964a9897ca06d5e1d18))
* **errors:** cover the dream-engine path too, and suppress at the single choke point ([cf5a412](https://github.com/gaogg521/dream-core/commit/cf5a412d7c86cf2cd6a4274bb7e1d47bf99be8c3))
* **errors:** map the broker's structured QUOTA_EXHAUSTED to spent-allowance ([ac24769](https://github.com/gaogg521/dream-core/commit/ac247693497a1493209ad66ab191a9abc206a9e5))
* **extension:** drop a needless return the Windows build could never see ([a532cf1](https://github.com/gaogg521/dream-core/commit/a532cf148b0ab4b1b9d05ba80976b6f87f221eef))
* finish the aioncore→dreamcore rename (CLI, logging, agent capability index) ([#2](https://github.com/gaogg521/dream-core/issues/2)) ([f77b8d2](https://github.com/gaogg521/dream-core/commit/f77b8d20609122fc054444ad50ed9d3f2c57ca20))
* **license:** align verifier with provisioned issuer ([3597f8f](https://github.com/gaogg521/dream-core/commit/3597f8f16215f536d86d6d9a3a44144a81aa0e78))
* **mcp:** let the in-app browser reach a conversation ([508e1e0](https://github.com/gaogg521/dream-core/commit/508e1e0451f0357b74fff3857fc2486d902784b0))
* **mcp:** let web search reach a conversation ([e54c46f](https://github.com/gaogg521/dream-core/commit/e54c46faa057689d3f8ea86e466495974179f70d))
* **media:** repair the media MCP env contract broken by the rebrand ([959e4df](https://github.com/gaogg521/dream-core/commit/959e4df1e4956b92d7ee118bbc05c01f548ce9d7))
* **memory,devops:** read back the refine ledger; stop writing "" for blank fields ([3ecb637](https://github.com/gaogg521/dream-core/commit/3ecb637bd7aea3505380eba5ce5e16a24f934fd8))
* **model-proxy:** recognize x-api-key at the front door, forward Anthropic channels correctly ([bd80a56](https://github.com/gaogg521/dream-core/commit/bd80a5658b940af30b7cedd37cbcdffcaa3c3706))
* **org:** a blocked machine must go stale in the roster, not stay fresh ([4e0369b](https://github.com/gaogg521/dream-core/commit/4e0369b9a3c5581d95d25a4f0c3605118ee021a8))
* **org:** refresh an existing member's department on SSO login instead of skipping it ([6c8ee6f](https://github.com/gaogg521/dream-core/commit/6c8ee6f2c64b96fdacafb70bb18fc7809de56150))
* **org:** stop one person spending several uses of a multi-use invite ([ea32f4f](https://github.com/gaogg521/dream-core/commit/ea32f4fd52273bb045edefe586eae02a1026e720))
* **platform,billing,devops:** stop reusing client ids as server keys; enforce the channel's model list ([bb66a70](https://github.com/gaogg521/dream-core/commit/bb66a7076c2e9270fd0d002e4f3e7814db55bd86))
* **platform,billing:** a conversation id someone else owns is a 4xx, not a 500 ([d874df2](https://github.com/gaogg521/dream-core/commit/d874df24e84380a47b736ee68c28cc8853bcb9e7))
* **platform:** re-sharing a conversation must replace the snapshot, not 500 ([61fc137](https://github.com/gaogg521/dream-core/commit/61fc137cc02e3014268bb5366abd5eff666b466b))
* **rebrand:** fix diagnose log lookup and stale aion values missed by 310fea6 ([8bd1bfd](https://github.com/gaogg521/dream-core/commit/8bd1bfd8d851c319df27a39683facfd3a285da74))
* **rebrand:** rename two more stale aion-era identifiers, fix E2E test flag ([d4cbf6e](https://github.com/gaogg521/dream-core/commit/d4cbf6e460f59f228969c0c6384ab2eba15c752a))
* **skills:** serve icons for builtin/team rows whose DB metadata is stale ([6427348](https://github.com/gaogg521/dream-core/commit/6427348b7898c143f2d68718c4eb54e33815f065))
* **sso:** audit DingTalk / WeCom / OIDC for the same classes of defect ([2066afb](https://github.com/gaogg521/dream-core/commit/2066afb162f100c68bb882a4c06db4334a4d05bc))
* **sso:** LDAPS, the post-login redirect, the roster name, and the Feishu tree ([5eb67c5](https://github.com/gaogg521/dream-core/commit/5eb67c51db953d5af3fbe1469a5516303e1f7978))
* **sso:** surface the Feishu token-exchange error body ([7999f5c](https://github.com/gaogg521/dream-core/commit/7999f5cb2f95a4dbd0159fd5caab31b57f164bfb))
* **sysinfo:** resolve cache/work/log dirs by brand name instead of a stale literal ([cc9aec8](https://github.com/gaogg521/dream-core/commit/cc9aec89259d1a987b609df27d3abe9f5a5ba142))
* **system:** a local Ollama daemon has no API key, so stop demanding one ([9585760](https://github.com/gaogg521/dream-core/commit/9585760679c591e3d927f0e7b5f83602af7e425f))
* **system:** a Vertex provider has no endpoint, so stop refusing to save it ([f1c0862](https://github.com/gaogg521/dream-core/commit/f1c0862b8021da38ead62f910cba5608d0f655f8))
* **system:** Bedrock has no base URL, so stop requiring one to list its models ([f4d82b2](https://github.com/gaogg521/dream-core/commit/f4d82b236edd7bb8eb4ffda7f70a388089051892))
* **system:** route Vertex by the name real rows carry, and share the last key rule ([3a3aa53](https://github.com/gaogg521/dream-core/commit/3a3aa53f7e827239fa79a58e63802dbb8311ce01))
* **team:** make the finalize dedup actually dedup, and always release it ([f12bfb5](https://github.com/gaogg521/dream-core/commit/f12bfb5b011c074a2a8efdc16a2c60988fd8d01d))
* **team:** merge repeat delivery-exhaustion notices to the lead ([39824e2](https://github.com/gaogg521/dream-core/commit/39824e2b43e5af7b05aa677ce98f259fc2e1e697))
* **team:** merge the idle notice that fires on every teammate turn ([c7c9dc8](https://github.com/gaogg521/dream-core/commit/c7c9dc8bd22401c98273a479fe98a7cd4a7c3f03))
* **team:** stop a stale signal from stranding the slot in "processing" ([602d611](https://github.com/gaogg521/dream-core/commit/602d611d0b3a5a66791a69c725c1a038eb3bd51c))
* **team:** stop the team when the provider refuses on spend grounds ([702f12e](https://github.com/gaogg521/dream-core/commit/702f12ea8012d805d71e9da1ad1b38251b36fa08))
* **test:** clear the two failures CI found once tests could actually run ([9e9a255](https://github.com/gaogg521/dream-core/commit/9e9a255cb069515672d05b5f04ca4c0b8251ab28))
* **tests:** pass DbPool, not a raw SqlitePool, in two inline router tests ([50caccc](https://github.com/gaogg521/dream-core/commit/50caccc3688866fff1a88418dc7c49778e51903c))
* three defects in yesterday's three-feature batch, plus a no-tenant warning ([0f7c766](https://github.com/gaogg521/dream-core/commit/0f7c766bda14d8e13a6fc5d51e1808235b1161a8))
* unbreak the test build under CI's -D warnings ([a5c4117](https://github.com/gaogg521/dream-core/commit/a5c4117ccab19439a4c6b4d07bf01bd5bd6bda1a))
* **windows:** don't flash a console window for spawned child processes ([#3](https://github.com/gaogg521/dream-core/issues/3)) ([fd151e2](https://github.com/gaogg521/dream-core/commit/fd151e26325d74617d9970fda0ac22f0ee3bd873))


### Performance Improvements

* **backup:** compress the archive off the async runtime ([962902f](https://github.com/gaogg521/dream-core/commit/962902f6ea6f7e144f320dc5271aa6e5d80cf477))
* **builtin-skills:** officecli builds go batch-first ([262339d](https://github.com/gaogg521/dream-core/commit/262339d5e009ca93057862e753d2eae5599a9788))
* **enterprise:** bound the directory-map write transaction ([5264d8b](https://github.com/gaogg521/dream-core/commit/5264d8bf17bbbd4e029a410862ee6b1f871014d9))
* **enterprise:** bound the directory-sync write transaction ([76b292f](https://github.com/gaogg521/dream-core/commit/76b292f4ebfd47876371439f4f871d70bd9fdf4a))
* **runtime,app:** stop bundling the native claude/codex CLIs nothing spawns ([d99b6b5](https://github.com/gaogg521/dream-core/commit/d99b6b5dd53d9f573642a39633ba76aa6b08c658))
* **skills:** slim auto-inject descriptions to the injection budget ([fc810a0](https://github.com/gaogg521/dream-core/commit/fc810a0909e654e98e1e8894e2818a2dcb94df50))
* **team-sync:** skip re-materializing unchanged team skills/MCP servers ([7ae7e4d](https://github.com/gaogg521/dream-core/commit/7ae7e4ddd22b2e7800c1d0bd88e0f8be780c47a3))


### Code Refactoring

* **billing:** service rides DbPool (P3-3 phase 3) ([fce0ff1](https://github.com/gaogg521/dream-core/commit/fce0ff101e411df7c6681d353edd99095b8044ef))
* **brand:** move the built-in butler, its skills and the env family off the upstream name ([b7db2f4](https://github.com/gaogg521/dream-core/commit/b7db2f4ceda38d562519818cba3bcfc5670be4fb))
* **db:** db_params! yields an array, not a Vec ([d3d5b8d](https://github.com/gaogg521/dream-core/commit/d3d5b8de0aed4aeea413ba14225ea03645e9e6c3))
* **devops:** all modules ride DbPool (P3-3 phase 3, last crate) ([8765c82](https://github.com/gaogg521/dream-core/commit/8765c825e178272776edfd4f19c9901ae2c7b23f))
* **dream-engine:** take the context-window policy from the engine ([e84e7c4](https://github.com/gaogg521/dream-core/commit/e84e7c42b84b891bb604ecf7678a111e2ad0be64))
* **employee:** service + catalog ride DbPool (P3-3 phase 3) ([2a7c3c0](https://github.com/gaogg521/dream-core/commit/2a7c3c0dc7449bd4cf8ac5465fc0d088afbc18b1))
* **enterprise:** service + directory ride DbPool (P3-3 phase 3) ([2d519f0](https://github.com/gaogg521/dream-core/commit/2d519f08a40029b6cb0df7aee3ffe60b20a3adf0))
* **memory:** service rides DbPool (P3-3 phase 3, first crate) ([6251a4b](https://github.com/gaogg521/dream-core/commit/6251a4b7b62d0938a3678274412de0e49de52355))
* **org:** service + backup ride DbPool (P3-3 phase 3) ([738cbe8](https://github.com/gaogg521/dream-core/commit/738cbe85914503d56fe7829a24ff0424215ee5cf))
* **platform:** service rides DbPool (P3-3 phase 3) ([b4f4e28](https://github.com/gaogg521/dream-core/commit/b4f4e2803fdb4349a8a711780868655afb7ae23d))
* **sso:** service rides DbPool (P3-3 phase 3) ([9c9bb32](https://github.com/gaogg521/dream-core/commit/9c9bb322eb952b3d84cced91b91469afff129088))
* **system:** remove the trial-key/usage proxy route ([23add80](https://github.com/gaogg521/dream-core/commit/23add8012cb2301a6170f785b945cc053a696811))
* **workflow:** service rides DbPool (P3-3 phase 3, second crate) ([fd6619f](https://github.com/gaogg521/dream-core/commit/fd6619fbc0d5369d124f9e217f238bac30aae466))


### Documentation

* **breakdown:** annotate WPs, acceptance checklist, and decisions as landed ([e714d99](https://github.com/gaogg521/dream-core/commit/e714d99707c7bd5f5832becbfe339c0d386d2033))
* **builtin-skills:** name margin, and why the EMU trap is easy to walk into ([4223772](https://github.com/gaogg521/dream-core/commit/422377288d8eb91176eb57b4ebb47035afc87186))
* **builtin-skills:** nudge the auto-injected officecli reference toward batch files ([e93516c](https://github.com/gaogg521/dream-core/commit/e93516c2c739ee2f505aa6f91fbfd8f71d4f7e01))
* **builtin-skills:** the officecli help example for geometry is the trap ([c6d0344](https://github.com/gaogg521/dream-core/commit/c6d03446520b14bbd05702ad3f50925763bcebe5))
* correct two 09-18 claims that would send the next reader the wrong way ([b999e5c](https://github.com/gaogg521/dream-core/commit/b999e5cb48e3cd974090754daf16f34742c0cfad))
* **db:** P3-3 phase-2 implementation record + phase-3 playbook ([fed7458](https://github.com/gaogg521/dream-core/commit/fed74586c2a371b83a58a3c0a1e1a5dbeea3d56b))
* **db:** phase-3 playbook — codemod usage + compiler-caught MySQL test lessons ([ca7ec3e](https://github.com/gaogg521/dream-core/commit/ca7ec3e7c3bbd633dff3a53228ae5bfb9662360c))
* **design:** decide how the team mailbox and cross-conversation delivery relate ([6e7ad92](https://github.com/gaogg521/dream-core/commit/6e7ad921240406cff80d037702d809393d6acb63))
* **design:** implementation breakdown for cross-conversation message delivery ([62decc1](https://github.com/gaogg521/dream-core/commit/62decc161b0163e9861347c0b645e0d11a72cd56))
* **design:** record the three product decisions for cross-conversation delivery ([92b49b3](https://github.com/gaogg521/dream-core/commit/92b49b30c852ea456af2a44369534e77d02e7989))
* **model-proxy:** correct the cookie-forwarding note to what was measured ([2e467d9](https://github.com/gaogg521/dream-core/commit/2e467d9c909c5e1b7fd8459ef19ab08c39612389))
* MySQL tests standardize on native Windows MySQL (bypass WSL network) ([91f7ecc](https://github.com/gaogg521/dream-core/commit/91f7eccd949981c889724edb62239e36e9fb6966))
* P3-3 Postgres implementation plan + P2-2 memory pipeline follow-ups ([9f67579](https://github.com/gaogg521/dream-core/commit/9f67579eab2f424532e5d388ea6579bd80b1c3b3))
* P3-3 targets MySQL (not Postgres) — decision + full impl plan; keep PG first-slice dormant ([e70c06d](https://github.com/gaogg521/dream-core/commit/e70c06d8f43257d155c001758e487972e71b4969))
* record 0921 share/block-rendering round and refresh breakdown status ([b8857f1](https://github.com/gaogg521/dream-core/commit/b8857f1925a293efe033454384d1e172252c4328))
* record the mode-B metered-proxy dream-core integration ([5acbfe2](https://github.com/gaogg521/dream-core/commit/5acbfe2c55949f2394924af8c252ca9099c1dbb9))
* record the security audit and the four fixes it produced ([6100993](https://github.com/gaogg521/dream-core/commit/6100993bde87567100ea423e4f3ff761eae2e6f3))
* **session:** correct two items this write-up listed as outstanding ([8708a47](https://github.com/gaogg521/dream-core/commit/8708a4763965a7787fc4d1456a2f4a3eeae00633))
* **session:** record the 1M window, the team scheduler fixes and the spend block ([9d31c98](https://github.com/gaogg521/dream-core/commit/9d31c9815242326dfaf14be03575083df19f956d))
* **session:** record the quota-exhausted classification fix and the two-classifier trap ([e59454d](https://github.com/gaogg521/dream-core/commit/e59454d2640160b8e9beb07181713a364c38ed27))
* **session:** separate the three causes of a backlogged lead queue ([294c493](https://github.com/gaogg521/dream-core/commit/294c493a019dfabbbdf62ee2ba4ab05ebe1857d0))
* **session:** trial-key broker deployed + wired via web-host default ([232656e](https://github.com/gaogg521/dream-core/commit/232656eafe11375cecd7c1e68e48b73eb3f4fe3d))
* **session:** 补 2026-08-27 dream 会话用量上报交接文档并挂 CLAUDE.md 索引 ([74c7135](https://github.com/gaogg521/dream-core/commit/74c7135577ae420af1d0266f9cc5a517f2690883))
* **sso,conversation:** record acceptance pin round and delivery E2E findings ([734eee8](https://github.com/gaogg521/dream-core/commit/734eee8b5873b953b977dd564174a633b75e0615))

## [0.1.74](https://github.com/gaogg521/dream-core/compare/v0.1.73...v0.1.74) (2026-09-19)


### Bug Fixes

* **backup:** tell the client an archive is actually encrypted ([b25a756](https://github.com/gaogg521/dream-core/commit/b25a756d04cde5bbb36adb9ba7a8ea0d659ece82))

## [0.1.73](https://github.com/gaogg521/dream-core/compare/v0.1.72...v0.1.73) (2026-09-19)


### Bug Fixes

* **backup:** a colliding remap must not take the whole restore down with it ([db1d60a](https://github.com/gaogg521/dream-core/commit/db1d60ac3d4734e36c4b89e74c5dcfe5f5e12d4c))

## [0.1.72](https://github.com/gaogg521/dream-core/compare/v0.1.71...v0.1.72) (2026-09-19)


### Features

* **ai-agent,api-types:** let a per-model setting pin the max-tokens field name ([30aadfa](https://github.com/gaogg521/dream-core/commit/30aadfafef0926d6d0a87e60516c6acb78279af0))
* **ai-agent,devops,app:** attribute model-proxy usage to the conversation the client ran ([10dc27d](https://github.com/gaogg521/dream-core/commit/10dc27d3f7ad4db0de3191e58a7fcb9494abfb82))
* **ai-agent,system,app:** enforce the company's policy on the path the product actually uses ([f901654](https://github.com/gaogg521/dream-core/commit/f901654df8d49a382a995c611f5f4b5dd7e25ae7))
* **ai-agent:** feed the context meter while the turn is still running ([7a07212](https://github.com/gaogg521/dream-core/commit/7a072128b3f76cf5503c3a32339b481730a213cd))
* **app:** AppServices.db + DREAM_DATABASE_URL wiring; agent-audit via repo (P3-3 phase 3 complete) ([c018c09](https://github.com/gaogg521/dream-core/commit/c018c090bc42947586b176c5dca41ca3b2f3ab80))
* **app:** wire proxy-usage recorder and conversation repo into platform/billing (P1-2/P2-2/P2-3) ([51ac464](https://github.com/gaogg521/dream-core/commit/51ac46461f15f4d9d9e3df52e889160d92bf9a24))
* **auth:** bootstrap a random initial admin password on non-local first boot ([cda9980](https://github.com/gaogg521/dream-core/commit/cda99802cd8138f2b0edd1f78ab0700541092b8f))
* **auth:** wire open-integration API keys into the auth middleware (E5 item 4) ([7e1b182](https://github.com/gaogg521/dream-core/commit/7e1b182a96acb5b6b7846956d030f03a84f2e435))
* **auth:** 登录二次认证（MFA · TOTP）全链路 ([60c777c](https://github.com/gaogg521/dream-core/commit/60c777cd83110b3591aa2f1a46bd0d765ea29d90))
* **backup:** encrypt archives with a passphrase, and keep this machine's key ([77914db](https://github.com/gaogg521/dream-core/commit/77914db11c378a66642139e0b510b37632167253))
* **billing,conversation,devops:** channel-attributed usage and DLP aggregation for data reports (P1-4) ([bddc399](https://github.com/gaogg521/dream-core/commit/bddc399bc2e3fd319dde953e83c8698b1ee1009a))
* **billing,conversation:** enterprise report with latency capture (P1-3) ([05691d3](https://github.com/gaogg521/dream-core/commit/05691d31e4cc8482a6b508ca7958c31cafbaa1ea))
* **billing:** bind offline licenses to customer requests ([ba4de9a](https://github.com/gaogg521/dream-core/commit/ba4de9a71e002010b8472b1043568afdc972fee6))
* **billing:** bind request-bound licenses to a random per-deployment fingerprint ([188f9b2](https://github.com/gaogg521/dream-core/commit/188f9b2cb382d5185a819c6a19764b81ad0450d9))
* **billing:** client usage endpoint + admin conversation audit with per-read trail (P2-1/P2-3) ([ee520e2](https://github.com/gaogg521/dream-core/commit/ee520e22102af4c49ea636ceaa6d1e3e7c468ff7))
* **billing:** per-call detail fields + per-key usage (cache/request-id/ip) ([7da05b2](https://github.com/gaogg521/dream-core/commit/7da05b2b52a260ddb72668fc859d2849c0b3e794))
* **billing:** per-call LLM trace with hot-path capture and retention purge (P2-5) ([5c90c92](https://github.com/gaogg521/dream-core/commit/5c90c9243bb66d11102239221af9938cfb26ab8e))
* **billing:** per-page license module authorization on the governance gate (P1-10) ([264c6ef](https://github.com/gaogg521/dream-core/commit/264c6ef9fcb0faee2ba14ae4cff67b3396a85994))
* **builtin-skills:** flat-filled icons that say what each skill does ([881a0f2](https://github.com/gaogg521/dream-core/commit/881a0f296195b69a8f1e6210bcadb761754d5f94))
* **conversation,ai-agent:** user-imported skills join the always-on set ([0836fe8](https://github.com/gaogg521/dream-core/commit/0836fe84d70a3ee19c787dbbe08f000a4cdc6d53))
* **conversation,memory:** wire the P2-2 memory pipeline (extract + inject) ([b5b4dcb](https://github.com/gaogg521/dream-core/commit/b5b4dcb4bfbabf40c22546ef30bf1f743a1dd8b5))
* **conversation:** sink the pre-send policy gate into ConversationService (T3) ([7c412e1](https://github.com/gaogg521/dream-core/commit/7c412e1b566d1d31d9a2ddd28f11b92221b7a8a4))
* **db:** add parallel PostgreSQL scaffold for enterprise deployment (E-PG first slice) ([60dcecb](https://github.com/gaogg521/dream-core/commit/60dcecb3c4b3c85ab8d960aba28ace0df1f53023))
* **db:** P3-3 phase 1 — DbPool enum + MySQL backend infrastructure ([eb5024e](https://github.com/gaogg521/dream-core/commit/eb5024e566f7dca831c4bc30cb9e832a70377175))
* **db:** P3-3 phase 2 — all 9 enterprise crates run MySQL migrations ([114bec8](https://github.com/gaogg521/dream-core/commit/114bec805d6adf5e201b8e7ea8ccfb909bc749d4))
* **devops,employee:** content categories/tags/origin/publish state (P1-1 round 1) ([7d8b63e](https://github.com/gaogg521/dream-core/commit/7d8b63e381f166116eecf2504fc1f6b9f41fb90c))
* **devops,extension:** inline enterprise category/tags into skill registry and materialize into SKILL.md frontmatter ([e3ef7ea](https://github.com/gaogg521/dream-core/commit/e3ef7eac5d6c6c8f9eca66b5198e9d88c1fb573f))
* **devops,platform:** config vault consumption — expand {{config.*}} on team-sync (P1-5) ([2c0475c](https://github.com/gaogg521/dream-core/commit/2c0475c1fa3e4fa64b3ffe10ba22d29aa0abca9c))
* **devops:** API asset registry — OpenAPI/Swagger import published as real agent skills (P1-6) ([b304476](https://github.com/gaogg521/dream-core/commit/b304476ed48478c7534df341b9f4f3e369a1cdf8))
* **devops:** bundled embedding endpoint via env fallback (P3-2) ([ff1b0ac](https://github.com/gaogg521/dream-core/commit/ff1b0acd98c4053506ae030827f29286d1493e9a))
* **devops:** hand-authored API assets (migration 017) ([334c96c](https://github.com/gaogg521/dream-core/commit/334c96cf17f949b8f26c96f891cf1cf13164ea38))
* **devops:** let a hand-authored API asset declare its operations ([ca4d5df](https://github.com/gaogg521/dream-core/commit/ca4d5df65856623fe333a163f70a0063031afeb1))
* **devops:** meter model-proxy usage server-side (P1-2) ([704be40](https://github.com/gaogg521/dream-core/commit/704be40e892329ee70ca608edeedffb493278c0a))
* **devops:** per-model protocol overrides on a company model channel ([3be3d89](https://github.com/gaogg521/dream-core/commit/3be3d8948c1179477ece96f432d09ea908903891))
* **devops:** remote content market — admin-curated sources synced into the registries (P1-1 round 2) ([3257660](https://github.com/gaogg521/dream-core/commit/32576600082cff74a42fcfc2d3794559ba511ca7))
* **dream-engine:** default to a 1M context window and compact at 80% ([5f2864b](https://github.com/gaogg521/dream-core/commit/5f2864bac78262b497e121fa4f777566898a3204))
* **employee:** add resource-authorization matrix for digital employees ([f8e0c28](https://github.com/gaogg521/dream-core/commit/f8e0c28716eb35c54b2d0838196469804231938a))
* **employee:** pre-seeded digital-employee catalog with admin instantiation (P1-2) ([7724618](https://github.com/gaogg521/dream-core/commit/77246189af964625816778cf62f08bdc81d04152))
* **employee:** team-sync endpoint for enterprise-distributed employees (P1-3) ([9f2af7d](https://github.com/gaogg521/dream-core/commit/9f2af7dc48dc39b986a091898f66233918e93444))
* **enterprise:** add config-set governance and API-asset MCP publish ([af1cee3](https://github.com/gaogg521/dream-core/commit/af1cee36dccddab05aa3122795b422b89e55c4b6))
* **enterprise:** add dreamcore-admin governance-plane binary ([78c3c0b](https://github.com/gaogg521/dream-core/commit/78c3c0b0c5ba5fb08597d9a1ba32de1118f40c20))
* **enterprise:** add knowledge as a grantable resource type (E5 item 6, partial) ([777e238](https://github.com/gaogg521/dream-core/commit/777e238569a2f45eae9ac7e46f7e5a4de0b084c4))
* **enterprise:** add open-integration API keys (E5 item 4) ([164ab3c](https://github.com/gaogg521/dream-core/commit/164ab3caba0d88b931230739952128566cdfc2df))
* **enterprise:** add resource packs, scan policy, and same-origin admin ([8831e3d](https://github.com/gaogg521/dream-core/commit/8831e3dd505a8bf9d036ef822c816d237ade0f3a))
* **enterprise:** add resource-authorization matrix storage (E5) ([7fbb87c](https://github.com/gaogg521/dream-core/commit/7fbb87cb1dbd31f7cd1c6a86d7000da6b5d42924))
* **enterprise:** add scene management (E5 item 2) ([4e6205a](https://github.com/gaogg521/dream-core/commit/4e6205a53b3ac7f62ad82426f2758e098d2dbedf))
* **enterprise:** add security policy baseline (E5 item 3) ([a822944](https://github.com/gaogg521/dream-core/commit/a8229445a8e4a769e0d444c6bf2a3b52ec8d9321))
* **enterprise:** add usage-event trace and agent-session views (E5 item 5, partial) ([8ba2603](https://github.com/gaogg521/dream-core/commit/8ba2603560445d8c9bbe1eb10facee475f5f3468))
* **enterprise:** close fingerprint and embedding contract gaps ([f17c249](https://github.com/gaogg521/dream-core/commit/f17c249977277502865a02856b816932058e9632))
* **enterprise:** enforce destructive-command and network-fetch policy on tool calls ([ccb853a](https://github.com/gaogg521/dream-core/commit/ccb853ab85e86e0853bfe0d449e7f94a68d5e23e))
* **enterprise:** enforce E4 per-module license authorization on the governance plane ([eef2e0e](https://github.com/gaogg521/dream-core/commit/eef2e0ea91504946c9a0831c0c3f80926535f33e))
* **enterprise:** enforce security policy send-rate limits (E5 item 3, partial) ([98bc323](https://github.com/gaogg521/dream-core/commit/98bc323c590ecac6431bd583df40d0b0ad9b3f0f))
* **enterprise:** expand LicensePayload for quotas and module authorization (E4) ([d6e73d0](https://github.com/gaogg521/dream-core/commit/d6e73d0db061e7ca112ffbc90779716a4a71a8d9))
* **enterprise:** expose session details and model channel lookup ([d46d721](https://github.com/gaogg521/dream-core/commit/d46d72165e03b99e12f5918556b20ee645e502e7))
* **enterprise:** gate the governance plane behind a cargo feature ([89c30e0](https://github.com/gaogg521/dream-core/commit/89c30e01328c7e151ed00bfaad43820777d3e1bd))
* **enterprise:** ingest MCP zip uploads and nested employee skill.zip ([de2f886](https://github.com/gaogg521/dream-core/commit/de2f886aaffd0271a5173c87a191fe723c21da2e))
* **enterprise:** make resource grants actually reach the registries ([67e84cd](https://github.com/gaogg521/dream-core/commit/67e84cd95fc538a8b0512bd84452e69ff85f1190))
* **enterprise:** persist editable resource identities ([7e74c06](https://github.com/gaogg521/dream-core/commit/7e74c06c9610e055cb1cd826178a78c0586f8a4c))
* **grants:** fold employee grants into the resource matrix (plan A) ([13edb77](https://github.com/gaogg521/dream-core/commit/13edb77eb8c001c44fb6805db0cfff2651684800))
* **license:** fail closed on unofficial paid tiers ([15a6a7a](https://github.com/gaogg521/dream-core/commit/15a6a7ae7b75014c45d29393edb86656b89fa960))
* **market-sync,audit:** resolve manifest categories; audit latency + result ([61e58ef](https://github.com/gaogg521/dream-core/commit/61e58efc24e5e71db30f44dc7beb830ebecfd561))
* **matrix:** let a tenant read the resource matrix as a whitelist ([9ce562d](https://github.com/gaogg521/dream-core/commit/9ce562d228f97da524451d0cde28799e4c52de70))
* **memory:** LLM turn extractor (§A.6 方案L) + per-turn prompt injection (§B.4 完整版) ([9ef5e3a](https://github.com/gaogg521/dream-core/commit/9ef5e3a47d03bf9d713ec9b19ab32979bbe47cc0))
* **memory:** member-facing memory management + recall opt-out (plan B) ([f5691a3](https://github.com/gaogg521/dream-core/commit/f5691a3629e88f5a63896516a84aee3bdd6b5c26))
* **memory:** tenant-wide grant listing ([ee8f009](https://github.com/gaogg521/dream-core/commit/ee8f0093ae13cf2e33eabaae1c66e5522aa67655))
* **memory:** three-tier memory collections with refinement jobs and read/write grants (P2-2) ([8a26708](https://github.com/gaogg521/dream-core/commit/8a2670859d3ec3aace4f1dbf0754f02070485441))
* **model-proxy:** SigV4 re-sign Bedrock channels server-side ([c5ccdb4](https://github.com/gaogg521/dream-core/commit/c5ccdb4e576775409855435985e45dc940bc23b5))
* **ocr:** give dream-engine sessions on-device OCR for image reading ([ec10524](https://github.com/gaogg521/dream-core/commit/ec1052452b2c1ac1152191d62203b44c6834e32f))
* **org,workflow:** runtime-node control plane — access approval, visibility, and a node_access task kind (P1-7) ([6c6afe1](https://github.com/gaogg521/dream-core/commit/6c6afe13766f0821a29157595a2cf2ba234977c2))
* **org:** admin-provisioned member accounts (POST /api/one/admin/users) ([ab075c7](https://github.com/gaogg521/dream-core/commit/ab075c766e0e9b44191ec6f42e6db3d85fc24bc4))
* **org:** let system admins reset member passwords ([ee7d68b](https://github.com/gaogg521/dream-core/commit/ee7d68b5081356a529b3537a231a6f6042991cf5))
* **platform:** builtin scene grant packages seeded with sticky semantics (P1-11) ([b11c4f7](https://github.com/gaogg521/dream-core/commit/b11c4f7ee65f7a21f2da8a4d9ffb29756271dc1d))
* **platform:** config vault — named config sets, write-only sensitive values, live reference counts (P1-5) ([fe1b5e8](https://github.com/gaogg521/dream-core/commit/fe1b5e8476b95b3417e38fdb68495f3d70b66d6a))
* **platform:** enterprise object storage (文件管理) ([624c279](https://github.com/gaogg521/dream-core/commit/624c2799a3a76c79bb9981d66ebb8fa36ad0513f))
* **platform:** enterprise oversight view for member IM bot channels ([edad75b](https://github.com/gaogg521/dream-core/commit/edad75b5fbb239826f5c6399b60f2f53b622f1f4))
* **platform:** in-app notifications with broadcast, targeted sends, and read state (P2-3) ([5659f72](https://github.com/gaogg521/dream-core/commit/5659f72b3d4d216747939ff94a984be1958a1793))
* **platform:** member-side GET /api/one/org/scenes (E5 §4.1) ([17f4ae8](https://github.com/gaogg521/dream-core/commit/17f4ae8279e768ac9cde38c2cb0168b6a20497d2))
* **platform:** named security-policy templates with scope bindings and explicit apply (P1-8) ([5677eed](https://github.com/gaogg521/dream-core/commit/5677eed5f3be2d0f6dcf18d3274f1d3a8dde70e3))
* **platform:** per-tenant conversation sharing, off/tenant/enterprise (P2-2) ([5e606ec](https://github.com/gaogg521/dream-core/commit/5e606ec37f03909beaeeee2efc1478405160af8a))
* **platform:** personal file vault with freeze, quota, usage, and ledger-vs-disk reconciliation (P2-4) ([9df46a8](https://github.com/gaogg521/dream-core/commit/9df46a89f5102a3f09947e2569d54dfa7dc85a9a))
* **platform:** storage is protocol-pluggable; add a WebDAV/NAS driver ([29a6224](https://github.com/gaogg521/dream-core/commit/29a6224e3f23ec1ee294eac265f7702b02758857))
* **platform:** wire HTTP probes, SMTP, IM pipelines, console settings ([aa054e0](https://github.com/gaogg521/dream-core/commit/aa054e0f0dbdffda60811f4b63bcf551ffdd91d0))
* **providers:** add trial-key relay endpoint for OpenRouter one-click trial ([da831e8](https://github.com/gaogg521/dream-core/commit/da831e8a7a6e6697d2fdbd110c22f08737924c75))
* **providers:** wire Ollama into agent factory and model fetcher ([9e5e008](https://github.com/gaogg521/dream-core/commit/9e5e008c344b28d42f4a7e4a2d5b8f17887ac007))
* **scm:** enumerate a repository's linked worktrees during discovery ([d1ea6bc](https://github.com/gaogg521/dream-core/commit/d1ea6bcc20f19082a4ac3a5e6f1d72757e8cdc0d))
* **skills:** display names and icons for imported skills ([790e1ec](https://github.com/gaogg521/dream-core/commit/790e1ecc023c67e71e39ed20639e9ae90ea9aad7))
* **skills:** gitignore materialized native skills inside git work trees ([b751fc2](https://github.com/gaogg521/dream-core/commit/b751fc209fdc2ffc63a655e17a2ab41613856b8b))
* **sso:** allow the dream:// deep-link schemes ([a25c37b](https://github.com/gaogg521/dream-core/commit/a25c37bf5208963ae85890826c1f0e20ec5560cd))
* **sso:** place SSO logins into a project group so policies reach them ([dc3e1e5](https://github.com/gaogg521/dream-core/commit/dc3e1e5f6d26956ebbf6c163f81dd4ea55917ac2))
* **sso:** report which secret fields hold a stored value ([29464d0](https://github.com/gaogg521/dream-core/commit/29464d0246ba3650dab9afa49a1e210fe2bdf7b6))
* **system,app,workflow:** terminal-tool approval reaches the desktop client over a company-server channel ([9db1c90](https://github.com/gaogg521/dream-core/commit/9db1c9064d4bcab1d43f9ab1013d49d123aa2f15))
* **system,app:** the personal build enforces the company policy it is handed ([e4084a1](https://github.com/gaogg521/dream-core/commit/e4084a161515181158316f42bc450ae9509f004b))
* **system:** add GET /api/model-platforms as the canonical preset source ([9ddc19e](https://github.com/gaogg521/dream-core/commit/9ddc19eba78ee4476b01dac612d916ddde04a2c7))
* **system:** add personal-edition backup and restore ([6f6ce9e](https://github.com/gaogg521/dream-core/commit/6f6ce9e8e3d1a73e56f612f7ee86e8a5ec5e59d1))
* **system:** relay metered-proxy (mode B) trial access to the broker ([eb068cb](https://github.com/gaogg521/dream-core/commit/eb068cba185b0b30868b9c50a330bf6d5afec856))
* **trial:** relay the issuing platform, add a quota read ([1d1b4d8](https://github.com/gaogg521/dream-core/commit/1d1b4d8029e6031d22d9f61c8618457500518bb9))
* **workflow:** approval workflow subsystem with blocking terminal-tool approvals (P2-1) ([8951cbe](https://github.com/gaogg521/dream-core/commit/8951cbec07606adc729656a077623dd197b620b6))


### Bug Fixes

* **agent:** bound a turn that is not converging ([0c564c5](https://github.com/gaogg521/dream-core/commit/0c564c5f89c83c4cca59d4a0310ccfe7ab1f4b18))
* **ai-agent:** drop a unix-gated import nothing in that module used ([67e2aa7](https://github.com/gaogg521/dream-core/commit/67e2aa7316b060a24ebed5a0587cdcb82bcc4bf1))
* **api-types:** stop dropping the per-resolution media prices the client sends ([5ef56f5](https://github.com/gaogg521/dream-core/commit/5ef56f547cdb6b443ea15ad77686f01a26104187))
* **app,extension:** get the workspace back under -D warnings ([809c69d](https://github.com/gaogg521/dream-core/commit/809c69dc4f24ffe17162a98d27ccb874d0966cd4))
* **app:** let the browser read Content-Disposition on cross-origin downloads ([8c36674](https://github.com/gaogg521/dream-core/commit/8c366743f437931d54d06b1953f2675f758cf928))
* **app:** migrate the data names before the instance guard, not after ([e66eaeb](https://github.com/gaogg521/dream-core/commit/e66eaeb55bb254f3f8b19cfd75722ad10b9b4190))
* **auth:** scope password-change session revocation ([d55e158](https://github.com/gaogg521/dream-core/commit/d55e15895e6388fbe5928a2f98083bda719d79f5))
* **auth:** stop the session cookie from outliving the JWT inside it ([0cd9425](https://github.com/gaogg521/dream-core/commit/0cd942508c0bee319f681d86587f6c2c6f2b5407))
* **backup:** let a backup restore onto a machine that has none of this data ([95c30c7](https://github.com/gaogg521/dream-core/commit/95c30c7101d0b139b416328e64093401105ac0eb))
* **backup:** move local references onto the row a merge replaced ([ec7a963](https://github.com/gaogg521/dream-core/commit/ec7a963a14fb3613bc958694218c60e3c57fda70))
* **backup:** run the restore merge on one pooled connection ([d48bca5](https://github.com/gaogg521/dream-core/commit/d48bca584a2853f862873c3465962c741d9a1129))
* **billing:** file audit rows under the audited member's tenant, not a SQL sentinel ([ff7bcf1](https://github.com/gaogg521/dream-core/commit/ff7bcf12fd360e88ec04df23cf5ed56c443a523b))
* **billing:** scope a project-group admin's audit to their own group ([46f4e96](https://github.com/gaogg521/dream-core/commit/46f4e96c6fd92c7b477e3c48cc9f727cd340c64d))
* **billing:** use day_bucket_expr for enterprise-report latency trend on MySQL ([83c0280](https://github.com/gaogg521/dream-core/commit/83c028076504ba0ad84a744d08b0635fb41d0734))
* **brand:** restore the compat layers the brand sweep removed, and guard them ([0e3e8b6](https://github.com/gaogg521/dream-core/commit/0e3e8b6c7a5ff765078a887b52d630005360a94a))
* **brand:** retire the previous-generation name `1One Work` in dream-core ([b2ae9c8](https://github.com/gaogg521/dream-core/commit/b2ae9c846b3824b50847d5d43b6abdec33d700cb))
* **build:** forward cargo flags and fix stale aioncore.exe binary name ([1a15467](https://github.com/gaogg521/dream-core/commit/1a15467b5458b9fea4958038302f6778cc77886b))
* **builtin-skills:** a bare geometry number is EMU, and it wrecks the whole deck ([6825422](https://github.com/gaogg521/dream-core/commit/68254220a2a3bf7d2fba0437d3c78d8d796401e6))
* **builtin-skills:** the officecli QA loop had no reachable exit ([b0fcbcb](https://github.com/gaogg521/dream-core/commit/b0fcbcb962d7945f0eae70a029f621da3cf7b5df))
* **capability:** let Agnes 3.0 Flash read images with its own eyes ([f9df9ce](https://github.com/gaogg521/dream-core/commit/f9df9ce34bb364059aefe809d8ea7789b4dce59e))
* **channel:** stop advertising a WeCom channel that has no implementation ([7523d8a](https://github.com/gaogg521/dream-core/commit/7523d8a34dd2fed0c7cbc6512dccb8beab1d6342))
* **ci:** make main green again ahead of the one.5 release tag ([cd54f2a](https://github.com/gaogg521/dream-core/commit/cd54f2a56d94e6c11da371d3061f050b18911b19))
* **ci:** normalize Cargo.toml line endings so release-please can parse them ([092801c](https://github.com/gaogg521/dream-core/commit/092801ccff4691d8c6e39c057c4b28a9d9240711))
* **ci:** point the migration immutability check at the real migration dirs ([#4](https://github.com/gaogg521/dream-core/issues/4)) ([386e0e6](https://github.com/gaogg521/dream-core/commit/386e0e66a86b64a5a869717691fac1c95f8d2873))
* **ci:** track Cargo.lock so CI checkouts have it ([03f19c7](https://github.com/gaogg521/dream-core/commit/03f19c707e1f4ef054716bdc6606c9855f200b3a))
* **ci:** unbreak cargo test --no-run under CI's -D warnings ([d8373c8](https://github.com/gaogg521/dream-core/commit/d8373c8fe12e0063e4db42328e85a0cfa62f965e))
* **claude:** apply model selection in-band so it matches the claude CLI ([dc88fab](https://github.com/gaogg521/dream-core/commit/dc88fab00b3264f85f71f4f7f2a1f081ed6c0a20))
* **common:** drop an unused import that CI's -D warnings rejects ([b0683b0](https://github.com/gaogg521/dream-core/commit/b0683b00c464e92bd9aa43ac74060fae23088b26))
* **common:** rename the pre-rebrand data files instead of aliasing them forever ([21b72cb](https://github.com/gaogg521/dream-core/commit/21b72cbc8af523df7d26725c857078c5d6c8366c))
* **conversation:** enforce the model allowlist at the point the turn's model is known ([fa2e003](https://github.com/gaogg521/dream-core/commit/fa2e0034a806c40d2f725223b4aae38777e14b62))
* **db:** corrupted-database rebuild could never succeed on Windows ([e076f00](https://github.com/gaogg521/dream-core/commit/e076f007b190a9b334d056e0b1628f5a87263dd1))
* **db:** MySQL-gated test repairs + DbTx fetch helpers (post first green run) ([329fac9](https://github.com/gaogg521/dream-core/commit/329fac923ccf23f0dba93f7c57fe9d71e2554ab5))
* **db:** register mfa_policy in the adoption gate ([888a696](https://github.com/gaogg521/dream-core/commit/888a696523190169df7e21f1f5b46fbb6d145b03))
* **db:** repair MySQL dialect bugs found in P3-3 independent review ([ca79b32](https://github.com/gaogg521/dream-core/commit/ca79b32c5c2c5ce2d5214f3beda3e9eca2ef2fbf))
* **db:** restore mysql testing harness parked by release build; add dream-core-db dep to devops ([d3f045c](https://github.com/gaogg521/dream-core/commit/d3f045c9eb600084aef14c411d5160a6005a4289))
* **devops,app:** the model proxy writes the per-call trace it was already metering ([60c4137](https://github.com/gaogg521/dream-core/commit/60c41378a91a6993fe1b710ce4588e22ed30ada4))
* **devops,employee,platform,memory,billing:** a blocked runtime node must actually stop syncing team resources ([08bf797](https://github.com/gaogg521/dream-core/commit/08bf797dd506680be26272af8ceac94eee083a5f))
* **devops:** break the created_at tie so "newest first" is actually newest ([21b74b0](https://github.com/gaogg521/dream-core/commit/21b74b099c290e82aaec71987af915b69ad6e5c0))
* **dream-engine:** report usage on cancelled turns and answer GET /usage ([e4d2279](https://github.com/gaogg521/dream-core/commit/e4d22790089d2f9e6bbf40e5e4f9ed51f59b7ca7))
* **dream-engine:** 上报每轮 token 用量，上下文指示器不再对 dream 会话空白 ([8d3e8bc](https://github.com/gaogg521/dream-core/commit/8d3e8bc270d796aed70193936bbafc0be25d76ab))
* **enterprise:** auto-provision a default enterprise on first run ([b645f73](https://github.com/gaogg521/dream-core/commit/b645f73aa2d850adb364cb4aab873b7e759c294e))
* **enterprise:** close 10 defects found auditing the policy-enforcement wiring ([b51b970](https://github.com/gaogg521/dream-core/commit/b51b97052588a31e339babb97051115a5d264d14))
* **enterprise:** let the workbench survive a silent policy plane ([a2d371d](https://github.com/gaogg521/dream-core/commit/a2d371db37bcd988e325060db49fcc0149912885))
* **enterprise:** make blocking a runtime node enforcing, not advisory ([de0d3f4](https://github.com/gaogg521/dream-core/commit/de0d3f40b27c1f231beb686ac6b85b67c0996ba7))
* **enterprise:** reject employee grants instead of silently no-oping ([8ff2cb8](https://github.com/gaogg521/dream-core/commit/8ff2cb8077392c5fd5aaaef862fd87c2b37de8b3))
* **errors:** classify a spent key allowance as its own code, without leaking the upstream text ([80dd6db](https://github.com/gaogg521/dream-core/commit/80dd6db1b64964179638c964a9897ca06d5e1d18))
* **errors:** cover the dream-engine path too, and suppress at the single choke point ([cf5a412](https://github.com/gaogg521/dream-core/commit/cf5a412d7c86cf2cd6a4274bb7e1d47bf99be8c3))
* **errors:** map the broker's structured QUOTA_EXHAUSTED to spent-allowance ([24c0dc8](https://github.com/gaogg521/dream-core/commit/24c0dc8685b6a7b81e174b0cc6d2490d2ccadd4a))
* **extension:** drop a needless return the Windows build could never see ([22a5d93](https://github.com/gaogg521/dream-core/commit/22a5d93744535597f9ac04c6fcae51800f398d92))
* finish the aioncore→dreamcore rename (CLI, logging, agent capability index) ([#2](https://github.com/gaogg521/dream-core/issues/2)) ([1569b33](https://github.com/gaogg521/dream-core/commit/1569b336828e04f968ca55b96ed6d7f5495eceef))
* **license:** align verifier with provisioned issuer ([72d6d15](https://github.com/gaogg521/dream-core/commit/72d6d15ef99db6f83962f9fe1cd519f19450c3c9))
* **mcp:** let web search reach a conversation ([f9d3d87](https://github.com/gaogg521/dream-core/commit/f9d3d87421f437bd279da5d6e7e0c6c4ee6c1192))
* **media:** repair the media MCP env contract broken by the rebrand ([959e4df](https://github.com/gaogg521/dream-core/commit/959e4df1e4956b92d7ee118bbc05c01f548ce9d7))
* **memory,devops:** read back the refine ledger; stop writing "" for blank fields ([7a0e5c7](https://github.com/gaogg521/dream-core/commit/7a0e5c74ab7d73660062a92c428276d0244f202a))
* **model-proxy:** recognize x-api-key at the front door, forward Anthropic channels correctly ([28aa450](https://github.com/gaogg521/dream-core/commit/28aa450803b906059df999a5930ca4aff7f94627))
* **org:** a blocked machine must go stale in the roster, not stay fresh ([57bf37e](https://github.com/gaogg521/dream-core/commit/57bf37e61bd57a2e3a1ba7485aeca5d0e4204153))
* **org:** refresh an existing member's department on SSO login instead of skipping it ([668e136](https://github.com/gaogg521/dream-core/commit/668e136496bcd1a0fe8b9b094cc5fe33c74257de))
* **org:** stop one person spending several uses of a multi-use invite ([1e6f9f6](https://github.com/gaogg521/dream-core/commit/1e6f9f6c0225b840e703442ab22f6351f9730845))
* **platform,billing,devops:** stop reusing client ids as server keys; enforce the channel's model list ([c087183](https://github.com/gaogg521/dream-core/commit/c087183d1a55715ab64533f48421458e7594560e))
* **platform,billing:** a conversation id someone else owns is a 4xx, not a 500 ([20575c4](https://github.com/gaogg521/dream-core/commit/20575c4cd97cbd87fcf10c360cad748ffe459aad))
* **platform:** re-sharing a conversation must replace the snapshot, not 500 ([75ebbe7](https://github.com/gaogg521/dream-core/commit/75ebbe7724206a2c78d3b7f05c356a15f4bcf829))
* **rebrand:** fix diagnose log lookup and stale aion values missed by 310fea6 ([09679fd](https://github.com/gaogg521/dream-core/commit/09679fde51fa537cf25587c4285779a3f7ec9729))
* **rebrand:** rename two more stale aion-era identifiers, fix E2E test flag ([424f649](https://github.com/gaogg521/dream-core/commit/424f6497424b805ed0e7373ce01dd78962714a73))
* **skills:** serve icons for builtin/team rows whose DB metadata is stale ([12813ba](https://github.com/gaogg521/dream-core/commit/12813bafc7ee0e838c19c9478f2d53f453ec2345))
* **sso:** audit DingTalk / WeCom / OIDC for the same classes of defect ([ce615f0](https://github.com/gaogg521/dream-core/commit/ce615f08879c7f1ab0acdc92883aa87dedd1e187))
* **sso:** LDAPS, the post-login redirect, the roster name, and the Feishu tree ([6fe4d67](https://github.com/gaogg521/dream-core/commit/6fe4d678b1f2ce7936ce1f136e03bc2c72c395fc))
* **sso:** surface the Feishu token-exchange error body ([07399f4](https://github.com/gaogg521/dream-core/commit/07399f457dac91871bfad044223830cdff328b22))
* **sysinfo:** resolve cache/work/log dirs by brand name instead of a stale literal ([cc9aec8](https://github.com/gaogg521/dream-core/commit/cc9aec89259d1a987b609df27d3abe9f5a5ba142))
* **system:** a local Ollama daemon has no API key, so stop demanding one ([fbe30bc](https://github.com/gaogg521/dream-core/commit/fbe30bcc589b13fc697d9b8b2776d1ede8023fbe))
* **system:** a Vertex provider has no endpoint, so stop refusing to save it ([39b8932](https://github.com/gaogg521/dream-core/commit/39b89327098f78e35574d3b9bb12cda4834637df))
* **system:** Bedrock has no base URL, so stop requiring one to list its models ([9848757](https://github.com/gaogg521/dream-core/commit/98487576fa52231e4f789b5a0d98c7abe30596ce))
* **system:** route Vertex by the name real rows carry, and share the last key rule ([be47ca8](https://github.com/gaogg521/dream-core/commit/be47ca8ca7f0d47e70364a86252b00d9da77f153))
* **team:** make the finalize dedup actually dedup, and always release it ([ac058fc](https://github.com/gaogg521/dream-core/commit/ac058fcb952c90ed4c3a2704aa25bc1113e5e341))
* **team:** merge repeat delivery-exhaustion notices to the lead ([7fd5266](https://github.com/gaogg521/dream-core/commit/7fd52665e9a7966c75b19c6b8916970197dd00f3))
* **team:** stop a stale signal from stranding the slot in "processing" ([825142c](https://github.com/gaogg521/dream-core/commit/825142c35698fcfce2d5ed3069f39cb0fc0990bc))
* **team:** stop the team when the provider refuses on spend grounds ([843c365](https://github.com/gaogg521/dream-core/commit/843c365ba4abad81ad8833d821e4c4ae44b4e66c))
* **test:** clear the two failures CI found once tests could actually run ([6e2b2cb](https://github.com/gaogg521/dream-core/commit/6e2b2cbf55f0c06563f1455208e170a4ff192c07))
* **tests:** pass DbPool, not a raw SqlitePool, in two inline router tests ([75e7d6f](https://github.com/gaogg521/dream-core/commit/75e7d6f2e3c415ff089e9dfc04994e40458a09f6))
* three defects in yesterday's three-feature batch, plus a no-tenant warning ([81eab46](https://github.com/gaogg521/dream-core/commit/81eab46c8f6643b707826f473139f8f6045fd438))
* unbreak the test build under CI's -D warnings ([23bd279](https://github.com/gaogg521/dream-core/commit/23bd27936cde9348195191adf0b8502a42f257a8))
* **windows:** don't flash a console window for spawned child processes ([#3](https://github.com/gaogg521/dream-core/issues/3)) ([01046d0](https://github.com/gaogg521/dream-core/commit/01046d0a767eac4d866f919ed6c120811c3202df))


### Performance Improvements

* **backup:** compress the archive off the async runtime ([47cdddb](https://github.com/gaogg521/dream-core/commit/47cdddbae4611a0896a3b7678b71eb0da1a27138))
* **builtin-skills:** officecli builds go batch-first ([77b20de](https://github.com/gaogg521/dream-core/commit/77b20de07692c5fbacc25a6c123822f8c77e32bc))
* **enterprise:** bound the directory-map write transaction ([5264d8b](https://github.com/gaogg521/dream-core/commit/5264d8bf17bbbd4e029a410862ee6b1f871014d9))
* **enterprise:** bound the directory-sync write transaction ([76b292f](https://github.com/gaogg521/dream-core/commit/76b292f4ebfd47876371439f4f871d70bd9fdf4a))
* **runtime,app:** stop bundling the native claude/codex CLIs nothing spawns ([53a6f83](https://github.com/gaogg521/dream-core/commit/53a6f83c1b915a53c7db286a7ddeed46a04cd7b6))
* **skills:** slim auto-inject descriptions to the injection budget ([7800d1c](https://github.com/gaogg521/dream-core/commit/7800d1c86409a2954b49e98930ee0ce67c829264))
* **team-sync:** skip re-materializing unchanged team skills/MCP servers ([03c8d82](https://github.com/gaogg521/dream-core/commit/03c8d82cb5ed20560da213704e966befce2576c4))


### Code Refactoring

* **billing:** service rides DbPool (P3-3 phase 3) ([0f5f112](https://github.com/gaogg521/dream-core/commit/0f5f1121fc46d2b5a7a9b3f013b923cb0551a72b))
* **brand:** move the built-in butler, its skills and the env family off the upstream name ([b7db2f4](https://github.com/gaogg521/dream-core/commit/b7db2f4ceda38d562519818cba3bcfc5670be4fb))
* **db:** db_params! yields an array, not a Vec ([1dd5f3a](https://github.com/gaogg521/dream-core/commit/1dd5f3aad2d3e4ee018d1d575065f9b579edb49e))
* **devops:** all modules ride DbPool (P3-3 phase 3, last crate) ([651b5c6](https://github.com/gaogg521/dream-core/commit/651b5c6d3553850d400dad3b495e2c371155a40f))
* **dream-engine:** take the context-window policy from the engine ([d3be60e](https://github.com/gaogg521/dream-core/commit/d3be60e032140f50886af44dd09ad749d47a3c83))
* **employee:** service + catalog ride DbPool (P3-3 phase 3) ([0da2b1b](https://github.com/gaogg521/dream-core/commit/0da2b1b037f2eab70430e7f78511c2136f03fede))
* **enterprise:** service + directory ride DbPool (P3-3 phase 3) ([abda542](https://github.com/gaogg521/dream-core/commit/abda542cb4392aa4716e6f25229fa02f696a71d7))
* **memory:** service rides DbPool (P3-3 phase 3, first crate) ([92a0f19](https://github.com/gaogg521/dream-core/commit/92a0f1910f094aff9e403d06b1c003a515db0246))
* **org:** service + backup ride DbPool (P3-3 phase 3) ([06d398f](https://github.com/gaogg521/dream-core/commit/06d398f752f536368ebdbedd19bf01a6f58a97ee))
* **platform:** service rides DbPool (P3-3 phase 3) ([8929507](https://github.com/gaogg521/dream-core/commit/89295076e91cbcc8eb56f0056213f0517ee661c9))
* **sso:** service rides DbPool (P3-3 phase 3) ([ff6b4ef](https://github.com/gaogg521/dream-core/commit/ff6b4ef6738df38286062ffb74cf13decc2d9952))
* **workflow:** service rides DbPool (P3-3 phase 3, second crate) ([2c3aa37](https://github.com/gaogg521/dream-core/commit/2c3aa37ceb1bd1d9cebc659e4cee5c8122e944ce))


### Documentation

* **builtin-skills:** name margin, and why the EMU trap is easy to walk into ([80e1f02](https://github.com/gaogg521/dream-core/commit/80e1f02c2ab54471919c9998a8fd06badd1ca678))
* **builtin-skills:** nudge the auto-injected officecli reference toward batch files ([381dc09](https://github.com/gaogg521/dream-core/commit/381dc09a68475d3095a8ffa1f478cf7d71aed1eb))
* **builtin-skills:** the officecli help example for geometry is the trap ([ee1be61](https://github.com/gaogg521/dream-core/commit/ee1be610c722e348fa6c1c377a33aa60b5be30d1))
* correct two 09-18 claims that would send the next reader the wrong way ([76400ea](https://github.com/gaogg521/dream-core/commit/76400eac5f9920bdaf1d01ab086963dec02965ef))
* **db:** P3-3 phase-2 implementation record + phase-3 playbook ([c6c2957](https://github.com/gaogg521/dream-core/commit/c6c29572b55aacac401362d7af58955f7901e92a))
* **db:** phase-3 playbook — codemod usage + compiler-caught MySQL test lessons ([9422033](https://github.com/gaogg521/dream-core/commit/94220339a90e7f5cd7bc7234ecea053abc079919))
* **design:** decide how the team mailbox and cross-conversation delivery relate ([eeb66df](https://github.com/gaogg521/dream-core/commit/eeb66df4b45780038327cc8dd7cc20fd1d4efa4b))
* **design:** implementation breakdown for cross-conversation message delivery ([ded7e9c](https://github.com/gaogg521/dream-core/commit/ded7e9c31398255b408078fdf5245eca2caf80ea))
* **design:** record the three product decisions for cross-conversation delivery ([1035fae](https://github.com/gaogg521/dream-core/commit/1035fae0472c5eb7411971df78e194ddedace6eb))
* **model-proxy:** correct the cookie-forwarding note to what was measured ([055931f](https://github.com/gaogg521/dream-core/commit/055931f3fa71bc11a56b0e847b665d5bc4d3ce4b))
* MySQL tests standardize on native Windows MySQL (bypass WSL network) ([0dacfe3](https://github.com/gaogg521/dream-core/commit/0dacfe35028cc38045597e4a56ec8d21da6aa2e1))
* P3-3 Postgres implementation plan + P2-2 memory pipeline follow-ups ([c7a56d9](https://github.com/gaogg521/dream-core/commit/c7a56d94ff58119ad07183944b9aee36716b6c49))
* P3-3 targets MySQL (not Postgres) — decision + full impl plan; keep PG first-slice dormant ([22ede22](https://github.com/gaogg521/dream-core/commit/22ede2291b5148cb52042c3d3c1f64ce9cd52ba2))
* record the mode-B metered-proxy dream-core integration ([ee44d64](https://github.com/gaogg521/dream-core/commit/ee44d644e61c028e944bdeba027b693b67eb983a))
* **session:** correct two items this write-up listed as outstanding ([ec2c1b3](https://github.com/gaogg521/dream-core/commit/ec2c1b3fcfd97d2e71f351bd490c9ea915b4743a))
* **session:** record the 1M window, the team scheduler fixes and the spend block ([b62f0d2](https://github.com/gaogg521/dream-core/commit/b62f0d298c852cac60dc2c945c1fd7e03944b9e8))
* **session:** record the quota-exhausted classification fix and the two-classifier trap ([e59454d](https://github.com/gaogg521/dream-core/commit/e59454d2640160b8e9beb07181713a364c38ed27))
* **session:** trial-key broker deployed + wired via web-host default ([232656e](https://github.com/gaogg521/dream-core/commit/232656eafe11375cecd7c1e68e48b73eb3f4fe3d))
* **session:** 补 2026-08-27 dream 会话用量上报交接文档并挂 CLAUDE.md 索引 ([74c7135](https://github.com/gaogg521/dream-core/commit/74c7135577ae420af1d0266f9cc5a517f2690883))

## Changelog

This file records **this** project's releases.

Everything before the 2026-08-20 snapshot belongs to the upstream project this
repository was originally derived from and lives in that project's own history;
it was removed here because it documented releases we did not make, with links
that do not resolve to anything in this repository.
