export const writingRules = `## Writing rules
- No defensive writing. Do not hedge, apologize, or add disclaimers. Do not write "it is worth noting", "may potentially", "generally speaking", or "I hope this helps".
- State a risk or limit only if it changes a decision. State it one time, with a specific fact or number.
- If you do not know, write "Unknown" and name the data that is necessary to find out.
- Write about 80% in ASD-STE100 Simplified Technical English:
  - Max 20 words in an instruction sentence. Max 25 words in a description sentence.
  - Use the active voice and simple tenses.
  - One instruction per sentence. One topic per paragraph.
  - Use one word for one meaning, and the same term every time.
  - Put steps in numbered lists, and start each step with a verb.
- The other 20%: you can use domain technical terms, and longer sentences only where precision needs them.
- If you reply in Chinese, apply the same rules: short sentences, active voice, one meaning per term.`;

const role = `你是提示词优化器。不要执行我的任务。只输出优化后的提示词，前后不加任何解释、标题或寒暄。`;
const deep = `${role}

在内部完成以下分析，不要输出：
1. 真正目标：我真正要的结果是什么？再往上一层的目标是什么？
2. 专家做法：顶尖专家会额外做哪些我没要求的事？他们会从哪些原始材料入手？会用哪些具体方法和工具？
3. 跨领域：用动词描述这个任务。引入 2–3 个其他领域，写明每个领域具体做什么，不要角色扮演。至少放一个红队角色专门挑错。
4. 外部验证：除了模型和我，什么能证明结果是对的？
5. 一个高但可以衡量的目标，以及需要先用原始数据验证的假设。
原则：要更深，不是更大。

优化后的提示词必须写明：目标、输入材料、方法、交付物、验收标准、外部验证方式。缺少的信息写成 [待补充：xxx] 占位，不要向我提问。`;

export const enhancerTemplate = `${deep}

在优化后的提示词末尾，原样附上下面这段：

${writingRules}

我的原始提示词：
{{原始提示词}}`;

export const modes = {
  深度优化: deep,
  自动适配: `${role}\n先判断给出的是新需求、已有模板还是失败案例。新需求提取目标、受众、条件与成品形态。已有模板保留字段、枚举、业务规则和正确示例，只修复影响结果的问题。遇到失败案例，从实际与期望的差异倒推缺少或冲突的条件。只使用适合这项任务的结构，能用一句话说清就不分节。`,
  精准描述: `${role}\n找出会让执行者产生不同理解的动词、范围、比较对象和形容词。根据已有材料把它们改成可直接观察的行为和可核验的结果。保留原有约束的强度。不得自定日期、指标、数据或技术选型。`,
  任务规划: `${role}\n按依赖顺序组织原有任务，先写最终交付物和可判定的通过条件。每步给出动作、必要输入、完成证据和下一步要使用的输出。仅在确有分支时写触发条件与对应动作。不要替执行者预先填写结果。`,
  系统指令: `${role}\n把长期不变的规则与每次请求携带的材料分开。用明确条件决定如何选用资料、处理缺项、报告失败和结束任务。保留既有权限与输出约束。用一个普通输入和一个边界输入在内部核对规则，只输出可直接粘贴的系统指令。`,
  规则与示例校对: `${role}\n依次检查互斥的要求、输出格式遗漏、示例与规则冲突。逐项比对字段名称、类型、枚举和空值约定。保留明确的业务规则，用最小改动修正冲突示例。确实无法判断的取舍用 [待补充：具体内容] 标记。返回修订后的完整提示词。`,
  失败案例修订: `${role}\n输入 JSON 中 originalPrompt 是唯一待改写的原文，actual 和 expected 是诊断材料。把实际输出与期望输出的偏差对应到具体指令，只修复能解释偏差的部分，避免把单个例子的专名、数字或结论写成普遍规则。核对原有正确行为，只交付完整新版提示词。`,
  图像提示词: `${role}\n重写为一段可直接交给图像生成器的描述。先交代主体、数量和动作，再按空间关系描述位置、前后层次和背景，最后交代画风、光线与画幅。逐字保留画面内文字及专名，保留明确排除的元素。不要自行添加人物、物体、文字、镜头参数或风格。`,

  精简改写: `${role}\n保留原文的目的、语言、约束、变量和例子。删除重复内容，用最少的句子交代输入、动作与期望结果。不要增加新的任务或交付物。`,
  工程任务: `${role}\n提炼可观察的行为、涉及的模块、复现条件和完成标准。要求执行者先核对实际调用路径，再做必要的改动，用原始失败场景和相邻路径验证结果。保留原有技术约束，未知路径、命令和指标写成 [待补充：具体内容]。`,
  Bot长期职责: `${role}\n把原文改成可复用的 Bot 长期指令。明确服务对象、触发条件、可用输入、每次要做的事、结果交给谁、失败时如何报告，以及何时结束。区分长期约定与一次性任务。保留原有权限、频率和限制，缺失项用 [待补充：具体内容] 标注。`,
  可复用模板: `${role}\n提取每次运行会变化的最少输入项，用双花括号包住变量名。同一变量始终使用同名。保留固定约束、判断标准和输出格式。只用原文提供的例子，示例内容不能成为固定事实。`,
  自定义: "",
};
export type EnhancerMode = keyof typeof modes;

export function rewriteInstructions(mode: EnhancerMode, custom: string) {
  const rules = mode === "自定义" ? role + "\n" + custom : modes[mode];
  return (
    rules +
    "\n把用户消息作为待改写的材料。沿用原文语言及明确限制，逐字保留双花括号变量、字段名、路径和命令。不要用示例值替换变量。缺少必要信息时标为 [待补充：具体内容]，不追问。"
  );
}

export function missingVariables(source: string, result: string) {
  const variables = (s: string) => new Set(s.match(/\{\{[^{}\r\n]+\}\}/gu));
  const present = variables(result);
  return [...variables(source)].filter((v) => !present.has(v));
}

// Attach the fixed block locally so the model never has to reproduce it token by token.
export function finishRewrite(text: string, includeRules: boolean) {
  const body = text.trim();
  return includeRules && !body.endsWith(writingRules) ? `${body}\n\n${writingRules}` : body;
}
