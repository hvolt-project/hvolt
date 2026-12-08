// stage: `validate_ui_syntax.js` —— **行为已由 `ets_checker` 承担，本模块不接线。**
//
// 判定（2026-11-27，依据是参考侧 shipped JS 的实现，读数见 `work/rule-fix/REPORT.md` 第 2 批）。
// 下面所有 `typescript.js` 指
// `<sdk>/default/openharmony/ets/build-tools/ets-loader/node_modules/typescript/lib/typescript.js`；
// `lib/*.js` 指同目录 `ets-loader/lib/`。那三个 `lib/*.js` 是单行 bundle，位置给字节偏移。
//
// 1. 参考侧这个文件输出 57 个 `10905xxx` 码；`hvolt` 全仓的引用实现覆盖其中 31 个，缺 26 个
//    （清单在末尾）。
// 2. 真正走 `validate_ui_syntax` 的入口只有一个：`lib/process_component_build.js` 的
//    `checkEtsComponent`（offset 102435）直调 `checkAllNode`（offset 102501），全仓没有第二个
//    调用点。`checkAllNode`（`lib/validate_ui_syntax.js` offset 48770）在
//    `isIdentifier(e.expression)` 时调三个子检查器：
//
// | 检查器 | 码 | 判定内容 |
// |---|---|---|
// | `checkNoChildComponent`（offset 48949） | 10905222 / 10905223 | 原子组件带子组件 |
// | `checkOneChildComponent`（offset 50124） | 10905220 / 10905221 | 单子组件子组件多于一个 |
// | `checkSpecificChildComponent`（offset 52586） | 10905219 | 受限组件的孩子不在允许集合里 |
//
//    三个名单都由 `lib/component_map.js` 的 `COMPONENT_MAP` 标志派生（offset 7526 `atomic`
//    → `AUTOMIC_COMPONENT` 55 个；offset 7604 `single` → `SINGLE_CHILD_COMPONENT` 18 个；
//    offset 7659 `children` → `SPECIFIC_CHILD_COMPONENT` 16 项）。
//    同族的第四条 `checkNonspecificParents`（10905201）不在 `checkAllNode` 里，在
//    `lib/process_component_build.js` offset 109070。
// 3. 这 6 个码 `hvolt` 已经在 `ets_checker` 里用纯文本扫描报出，码 / 锚（组件名起点）/ 消息
//    逐字一致：
//    * `child_count_violations` → 10905220 / 10905221 / 10905222 / 10905223（名单 55 / 18 个与
//      参考侧一致）
//    * `restricted_children_violations` → 10905219
//    * `SPECIFIC_PARENT_COMPONENT` 那条 → 10905201
//    回归验证（金标与 hvolt 侧一致）：`probes/probe-ui-check-no-child`（10905222 `Progress`
//    7:7）、`probes/probe-ui-check-one-child`（10905220 `Scroll` 6:5）、
//    `probes/probe-ui-check-specific-child`（10905219 `Grid` 6:5），以及仓内 fixture
//    `image-with-child`、`refresh-with-two`、`toggle-switch-one-child`、
//    `toggle-button-two-children`、`text-with-child`、`ui-restricted-children`、`ui-nested-parent`。
// 4. 所以把 `validate_ui_syntax` 接上去只会把同一批诊断报两遍；而且它还会丢列号：原来的
//    `TransformLog` 只有 `position: diagnostic.line`，与参考侧的 `<line>:<col>` 对不上。
//    它「声明收集」那一半也没有读者：`componentCollection` / `linkCollection` /
//    `stateCollection` / `enumCollection` 在 hvolt 里由各 stage 自己从源码读结构
//    （`process_component_class`、`process_component_member`、`process_component_build`），
//    全仓 `validate_ui_syntax::` 的调用点是 0（`mod.rs` 的声明除外）。
//
// 真缺口在别处，与 `checkAllNode` 无关：参考侧这个文件里还有这 26 个码 hvolt 没有，等有真实
// 需求再按实现逐个对齐（不照消息猜）：
//
// ```text
// 10905119 10905122 10905227 10905230 10905234 10905241 10905242 10905250 10905251
// 10905340 10905341 10905342 10905360 10905365 10905366 10905367 10905368 10905369
// 10905370 10905371 10905372 10905381 10905382 10905383 10905403 10905404
// ```
