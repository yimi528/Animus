import React from "react";

interface IconProps {
  className?: string;
}

const base = {
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.5,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
};

export const PlusIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M8 3.25v9.5M3.25 8h9.5" />
  </svg>
);

export const SendIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M2.5 8h11M9.5 4l4 4-4 4" />
  </svg>
);

export const StopIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <rect x="4" y="4" width="8" height="8" rx="1.2" />
  </svg>
);

export const RevokeIcon: React.FC<IconProps> = ({ className = "w-3 h-3" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M4.5 6.5H10a3 3 0 1 1 0 6H7.5M4.5 6.5 7 4M4.5 6.5 7 9" />
  </svg>
);

export const NodesIcon: React.FC<IconProps> = ({ className = "w-4 h-4" }) => (
  <svg viewBox="0 0 20 20" className={className} {...base}>
    <circle cx="10" cy="10" r="2.2" />
    <circle cx="4" cy="5" r="1.6" />
    <circle cx="16" cy="5.5" r="1.6" />
    <circle cx="15.5" cy="15.5" r="1.6" />
    <circle cx="4.5" cy="15" r="1.6" />
    <path d="M8.3 8.6 5.3 6.1M11.8 8.7 14.7 6.5M11.6 11.6 14.3 14.3M8.4 11.5 5.8 13.8" />
  </svg>
);

export const ChevronIcon: React.FC<IconProps & { open?: boolean }> = ({
  className = "w-3.5 h-3.5",
  open = false,
}) => (
  <svg
    viewBox="0 0 16 16"
    className={`${className} transition-transform duration-150 ${open ? "rotate-90" : ""}`}
    {...base}
  >
    <path d="M6 3.5 10.5 8 6 12.5" />
  </svg>
);

export const CopyIcon: React.FC<IconProps> = ({ className = "w-3 h-3" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <rect x="5.5" y="5.5" width="7.5" height="7.5" rx="1.2" />
    <path d="M10.5 5.5V3.8A1.3 1.3 0 0 0 9.2 2.5H3.8A1.3 1.3 0 0 0 2.5 3.8v5.4a1.3 1.3 0 0 0 1.3 1.3h1.7" />
  </svg>
);

export const CloudIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M4.5 12.5h7.2a2.6 2.6 0 0 0 .5-5.15A3.8 3.8 0 0 0 4.8 6.4a2.7 2.7 0 0 0-.3 6.1Z" />
  </svg>
);

export const CloseIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M4 4l8 8M12 4l-8 8" />
  </svg>
);

export const SidebarIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <rect x="2" y="2.5" width="12" height="11" rx="1.5" />
    <path d="M10 2.5v11" />
  </svg>
);

export const TrashIcon: React.FC<IconProps> = ({ className = "w-3 h-3" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M3 4.5h10M6.2 4.5V3.2h3.6v1.3M4.8 4.5l.6 8.2h5.2l.6-8.2" />
  </svg>
);

export const PaperclipIcon: React.FC<IconProps> = ({ className = "w-3.5 h-3.5" }) => (
  <svg viewBox="0 0 16 16" className={className} {...base}>
    <path d="M11.8 7.2 6.9 12.1a2.8 2.8 0 0 1-4-4l5.4-5.4a1.9 1.9 0 0 1 2.7 2.7L5.6 10.8a1 1 0 0 1-1.4-1.4l4.7-4.7" />
  </svg>
);
