import React from "react";

export const HankoMark: React.FC<{ size?: number; className?: string }> = ({
  size = 20,
  className = "",
}) => (
  <img src="/icon.svg" width={size} height={size} className={className} alt="" />
);
