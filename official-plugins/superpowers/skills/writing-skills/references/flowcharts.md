# 技能中的流程图规范

本参考文档隶属于 `superpowers:writing-skills`。

## 流程图用法

```dot
digraph when_flowchart {
    "需要展示信息？" [shape=diamond];
    "是否存在容易走偏的决策点？" [shape=diamond];
    "使用 Markdown 文本" [shape=box];
    "绘制小型内联流程图" [shape=box];

    "需要展示信息？" -> "是否存在容易走偏的决策点？" [label="是"];
    "是否存在容易走偏的决策点？" -> "绘制小型内联流程图" [label="是"];
    "是否存在容易走偏的决策点？" -> "使用 Markdown 文本" [label="否"];
}
```

**仅在以下情况使用流程图：**
- 不够直观的关键决策点
- 容易过早停下的循环流程
- “何时选用 A 而非 B”的分支判断

**切勿将流程图用于：**
- 参考资料 → 请用表格或列表
- 代码示例 → 请用 Markdown 代码块
- 线性顺序步骤 → 请用编号列表
- 没有实际语义的标签（例如 `step1`、`helper2`）

关于 Graphviz 样式约定，请参见同目录下的 `graphviz-conventions.dot`。

**为人类搭档生成可视化图形：** 可使用 `writing-skills` 目录下的 `render-graphs.js` 脚本将技能中的流程图渲染为 SVG，在该目录下执行：
```bash
node ./render-graphs.js ../some-skill           # 分别渲染每张图表
node ./render-graphs.js ../some-skill --combine # 将所有图表合并渲染为一张 SVG
```
