import type { CSSProperties } from 'react';

const paths = {
  settings:
    'M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8M9 3l-1 3-3 1-2 3 2 2-1 3 3 2 3-1 2 2 3-1 1-3 3-1 1-3-2-2 1-3-3-2-3 1-2-2Z',
  provider: 'M5 7h14v5H5zM5 16h14v5H5zM8 9.5h.01M8 18.5h.01M12 3v4M12 12v4',
  model: 'm12 3 9 5-9 5-9-5 9-5ZM3 12l9 5 9-5M3 16l9 5 9-5',
  agent: 'M8 4h8M12 4v4M5 8h14v12H5zM2 12v4M22 12v4M9 12v2M15 12v2M9 17h6',
  plus: 'M12 5v14M5 12h14',
  maximize: 'M8 3H3v5M16 3h5v5M21 16v5h-5M8 21H3v-5',
  minimize: 'M3 8h5V3M16 3v5h5M21 16h-5v5M8 21v-5H3',
  back: 'm10 5-7 7 7 7M3 12h18',
  close: 'm6 6 12 12M6 18 18 6',
  search: 'M10.5 3a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15M16 16l5 5',
  chevron: 'm9 5 7 7-7 7',
  check: 'm5 12 4 4L19 6',
  info: 'M12 8h.01M12 11v6M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20',
  trash: 'M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7M14 10v7',
  tool: 'm14 6 4 4 3-3a7 7 0 0 1-9 9l-6 6-4-4 6-6a7 7 0 0 1 9-9l-3 3Z',
  skill: 'M4 3h6a3 3 0 0 1 2 1 3 3 0 0 1 2-1h6v16h-6a3 3 0 0 0-2 1 3 3 0 0 0-2-1H4ZM12 4v16',
  edit: 'm15 4 5 5M4 15 16 3l5 5L9 20l-6 1 1-6Z',
} as const;
export function Icon({ name, size = 18, style }: { name: keyof typeof paths; size?: number; style?: CSSProperties }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.65"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      style={style}
    >
      <path d={paths[name]} />
    </svg>
  );
}
