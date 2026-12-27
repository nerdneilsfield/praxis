import { EditorView } from "@codemirror/view";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import type { Extension } from "@codemirror/state";
import { tags as t } from "@lezer/highlight";

function createEditorTheme(isDark: boolean): Extension {
  return EditorView.theme(
    {
      "&": {
        color: "var(--text-primary)",
        backgroundColor: "var(--bg-canvas)",
        fontSize: "var(--code-size)",
        fontFamily: "var(--font-mono)",
      },
      "&.cm-focused": {
        outline: "none",
      },
      ".cm-scroller": {
        fontFamily: "var(--font-mono)",
        lineHeight: "1.65",
        fontVariantLigatures: "none",
      },
      ".cm-content": {
        caretColor: "var(--signal)",
        padding: "6px 0",
      },
      ".cm-cursor, .cm-dropCursor": {
        borderLeftColor: "var(--signal)",
        borderLeftWidth: "2px",
      },
      "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection":
        {
          backgroundColor: "var(--accent-soft)",
        },
      ".cm-panels": {
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-primary)",
      },
      ".cm-panels.cm-panels-top": {
        borderBottom: "1px solid var(--border-subtle)",
      },
      ".cm-panels.cm-panels-bottom": {
        borderTop: "1px solid var(--border-subtle)",
      },
      ".cm-searchMatch": {
        backgroundColor: "var(--warn-soft)",
        outline: "1px solid var(--warn)",
        borderRadius: "2px",
      },
      ".cm-searchMatch.cm-searchMatch-selected": {
        backgroundColor: "var(--signal-soft)",
        outline: "1px solid var(--signal)",
      },
      ".cm-activeLine": {
        backgroundColor: isDark ? "rgba(255, 255, 255, 0.032)" : "rgba(0, 0, 0, 0.026)",
      },
      ".cm-selectionMatch": {
        backgroundColor: "var(--accent-soft)",
        borderRadius: "2px",
      },
      "&.cm-focused .cm-matchingBracket, &.cm-focused .cm-nonmatchingBracket": {
        backgroundColor: "var(--accent-soft)",
        outline: "1px solid var(--accent-border)",
        borderRadius: "2px",
      },
      ".cm-gutters": {
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-muted)",
        borderRight: "1px solid var(--border-subtle)",
        userSelect: "none",
      },
      ".cm-activeLineGutter": {
        backgroundColor: "var(--bg-hover)",
        color: "var(--text-primary)",
      },
      ".cm-foldPlaceholder": {
        backgroundColor: "var(--bg-elevated)",
        border: "1px solid var(--border-default)",
        color: "var(--text-muted)",
        padding: "0 4px",
        borderRadius: "3px",
      },
      ".cm-tooltip": {
        border: "1px solid var(--border-default)",
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-primary)",
        boxShadow: "var(--shadow-popover)",
      },
      ".cm-tooltip .cm-tooltip-arrow:before": {
        borderTopColor: "transparent",
        borderBottomColor: "transparent",
      },
      ".cm-tooltip .cm-tooltip-arrow:after": {
        borderTopColor: "var(--bg-surface)",
        borderBottomColor: "var(--bg-surface)",
      },
      ".cm-tooltip-autocomplete": {
        "& > ul > li[aria-selected]": {
          backgroundColor: "var(--accent-soft)",
          color: "var(--text-primary)",
        },
      },
    },
    { dark: isDark },
  );
}

function createHighlightStyle(isDark: boolean): HighlightStyle {
  // Pigment-tuned auxiliary tones complementing each palette's CSS variables:
  // Light (kinari / seiji / rikyu) vs Dark (sumi / kachi / kintsugi).
  const propertyColor = isDark ? "#8cc4d4" : "#22576b";
  const escapeColor = isDark ? "#e6a478" : "#a3471e";
  const tagColor = isDark ? "#e6856e" : "#b54229";
  const attrColor = isDark ? "#d8b468" : "#8a5a12";

  return HighlightStyle.define([
    { tag: [t.keyword, t.controlKeyword, t.moduleKeyword], color: "var(--signal)", fontWeight: "500" },
    {
      tag: [t.operatorKeyword, t.modifier, t.self, t.definitionKeyword],
      color: "var(--signal)",
    },
    {
      tag: [t.function(t.variableName), t.function(t.propertyName), t.labelName],
      color: "var(--accent)",
    },
    {
      tag: [t.typeName, t.className, t.macroName, t.namespace, t.annotation],
      color: "var(--user-bar)",
    },
    {
      tag: [t.string, t.inserted, t.character],
      color: "var(--ok)",
    },
    {
      tag: [t.special(t.string), t.regexp, t.escape],
      color: escapeColor,
    },
    {
      tag: [t.number, t.bool, t.atom, t.constant(t.name), t.standard(t.name), t.changed],
      color: "var(--warn)",
    },
    {
      tag: [t.propertyName, t.definition(t.propertyName)],
      color: propertyColor,
    },
    {
      tag: [t.tagName],
      color: tagColor,
    },
    {
      tag: [t.attributeName],
      color: attrColor,
    },
    {
      tag: [t.variableName, t.name, t.definition(t.variableName)],
      color: "var(--text-primary)",
    },
    {
      tag: [t.operator, t.punctuation, t.separator, t.bracket],
      color: "var(--text-secondary)",
    },
    {
      tag: [t.comment, t.meta, t.processingInstruction],
      color: "var(--text-muted)",
      fontStyle: "italic",
    },
    {
      tag: [t.heading, t.heading1, t.heading2, t.heading3],
      color: "var(--accent)",
      fontWeight: "600",
    },
    {
      tag: [t.link, t.url],
      color: "var(--accent)",
      textDecoration: "underline",
    },
    {
      tag: [t.strong],
      fontWeight: "600",
      color: "var(--text-primary)",
    },
    {
      tag: [t.emphasis],
      fontStyle: "italic",
      color: "var(--text-primary)",
    },
    {
      tag: [t.strikethrough],
      textDecoration: "line-through",
      color: "var(--text-muted)",
    },
    {
      tag: [t.invalid, t.deleted],
      color: "var(--danger)",
    },
  ]);
}

const darkThemeExtension: Extension = [
  createEditorTheme(true),
  syntaxHighlighting(createHighlightStyle(true)),
];

const lightThemeExtension: Extension = [
  createEditorTheme(false),
  syntaxHighlighting(createHighlightStyle(false)),
];

/**
 * CodeMirror 6 theme bound to the active palette via CSS custom properties.
 */
export function praxisCodeMirrorTheme(isDark: boolean): Extension {
  return isDark ? darkThemeExtension : lightThemeExtension;
}
