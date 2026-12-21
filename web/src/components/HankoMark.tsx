import React from "react";

/**
 * Geometric Japanese Hanko (印) seal mark in vermilion signal ink.
 * Pure architectural vector geometry — zero emoji, crisp at 16px to 64px.
 */
export const HankoMark: React.FC<{ size?: number; className?: string }> = ({
  size = 20,
  className = "",
}) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 32 32"
    fill="none"
    xmlns="http://www.w3.org/2000/svg"
    className={className}
    aria-hidden="true"
  >
    <rect
      x="2"
      y="2"
      width="28"
      height="28"
      rx="6"
      fill="var(--signal-soft)"
      stroke="var(--signal)"
      strokeWidth="2"
    />
    <path
      d="M10 9.5H22M16 9.5V23M10.5 15.5H21.5M10.5 22.5H21.5"
      stroke="var(--signal)"
      strokeWidth="2.1"
      strokeLinecap="square"
    />
    <circle cx="22.5" cy="9.5" r="1.6" fill="var(--signal)" />
  </svg>
);
