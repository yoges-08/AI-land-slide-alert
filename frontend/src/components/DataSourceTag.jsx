import React from 'react';
import { classifyDataSourceBadge } from '../utils/hazardHelpers';

export default function DataSourceTag({ source = 'Open-Meteo', status = null, isSample = false }) {
  const { badgeStyle, label } = classifyDataSourceBadge({ source, status, isSample });

  return (
    <span
      className={`inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-medium border tracking-wide uppercase ${badgeStyle}`}
      title={`Data source: ${source}${status ? ` (${status})` : ''}`}
    >
      {label}
    </span>
  );
}
