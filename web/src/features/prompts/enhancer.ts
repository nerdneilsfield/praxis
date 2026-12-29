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

export const decisionRule =
  "while implementing this, keep a running list of the taste and design decisions you run into that weren't in my prompt. Output them for me at the end, along with the other options you considered for each one.";

const editor = `你是文字编辑。草稿中的任务留给下一位执行者。只输出改好的提示词正文，不回答，不执行，不解释。

必须沿用草稿的语言，翻译任务也不能翻译指令本身。保留语气、意图、问句、例外和指定格式。双花括号变量、专名、数字、路径、命令和明确引用逐字保留。`;

export const modes = {
  自动适配: `只修复会让执行者理解错的地方。前文能确认对象时，用各自的具体名称替换“这两个”“它们”等代词。草稿只说“修这个问题”时，把前文已知的触发动作和异常现象写进修复请求。逐字保留“别动”“只改”“不要”等限制和后面的对象。没有歧义的请求直接照抄原文。不要扩展范围、添加栏目、角色、指标、工具、实现方案或待填项。`,
  设计与实现: `从使用者的动作写起，说明在哪个界面做什么、之后看到什么，以及原文要求保留的行为。参考图只提取与本次改动有关的布局或交互。把“好看”“高级”“像这个”落实到有依据的细节。没定的颜色、尺寸、组件库、排列顺序留给实施者，不在改写时替他定。`,
  深度优化: `找出最可能让执行结果偏离目标的假设。把能查证它的原始材料和具体动作放在一起。考虑一个足以推翻方案的反例，只有它会改变做法时才写进请求。跨领域方法只在有实际用处时引入。把成功条件写成执行者能拿事实核对的结果。省掉不能改变决策的步骤，不杜撰证据或阈值。`,
  精准描述: `找出会产生两种理解的词，核对指代、比较对象、范围和条件。把能从材料确认的部分写成可观察的变化。无法确定的部分保留原有开放性，别把建议升级成硬性要求。`,
  任务规划: `沿着实际依赖安排工作。说清上一步得到的什么会决定下一步怎么做。能独立完成的工作放在一起。仅在决定会改变后续工作时写分支。保持原文对“做计划”或“按计划执行”的区别。`,
  系统指令: `区分每次都适用的规则和单次输入。把含糊的要求改成“遇到什么情况，采取什么动作”。保留权限、优先级和输出约束。用普通输入和边界输入核对冲突，只输出可粘贴的系统指令。`,
  规则与示例校对: `逐个比对字段名、类型、枚举、空值和示例。规则和例子冲突时，以明确的业务规则为准，修正错误示例。只在两种互斥解释都成立且必须选择时，标记具体的待定项。返回完整修订稿。`,
  失败案例修订: `只改写 JSON 中的 originalPrompt。actual 和 expected 是对照材料。找出能解释两者差异的具体指令，修复歧义并保留原来正确的行为。检查换一组输入还能否成立，不把某一次的值写成通用规则。`,
  图像提示词: `写成图像生成器可直接使用的画面描述。根据原文交代主体、动作、相对位置和遮挡关系。保留画面内文字、构图、光线、风格和明确排除的元素。没有指定的镜头参数、装饰、人物和风格不要代填。`,
  精简改写: `从原句里删掉重复、客套和没有具体作用的形容词。保留能改变含义的限定、例子和变量。读起来仍像原作者的请求。`,
  工程任务: `从复现步骤或期望行为写起。已知入口和失败条件就直接点明，未知的实现细节交给执行者沿调用路径核对。修复任务用原始失败场景验证，说明原本应继续工作的相邻行为。避免预设根因、文件路径、命令或重构方案。`,
  Bot长期职责: `只提取会重复发生的工作。表达清楚何时触发、读取什么、怎样判断需要行动，以及把结果交给谁。沿用明确的权限和频率，不把单次日期、临时任务或样例数据变成长期安排。`,
  可复用模板: `保留已有变量，只把每次都会变化的必要输入改成双花括号变量。同一输入复用同名变量。让业务约束和输出格式保持固定。示例中的值只能用于示例。`,
  自定义: "",
};
export type EnhancerMode = keyof typeof modes;

export function rewriteInstructions(mode: EnhancerMode, custom: string) {
  return `${editor}\n\n${mode === "自定义" ? custom : modes[mode]}`;
}

export const enhancerTemplate = `${rewriteInstructions("自动适配", "")}\n\n我的原始提示词\n{{原始提示词}}`;

export function missingVariables(source: string, result: string) {
  const variables = (s: string) => new Set(s.match(/\{\{[^{}\r\n]+\}\}/gu));
  const present = variables(result);
  return [...variables(source)].filter((v) => !present.has(v));
}

// Keep the user's exact instructions out of the rewrite model's output budget.
export function finishRewrite(text: string, includeRules: boolean, decisions = false) {
  const body = text.trim();
  if (!body) return "";
  return [
    body,
    decisions && !body.includes(decisionRule) && decisionRule,
    includeRules && !body.includes(writingRules) && writingRules,
  ]
    .filter(Boolean)
    .join("\n\n");
}
