/**
 * Pure domain helpers shared across dashboard components and Node unit tests.
 */

export function findDistrictMatch(locations, selectedState, dist) {
  if (!dist || !Array.isArray(locations)) return null;
  const pool = selectedState
    ? locations.filter((l) => l && l.state === selectedState)
    : locations.filter(Boolean);
  return pool.find((l) => l.district === dist) || pool.find((l) => l.name === dist) || null;
}

export function filterLocationsList(locations, { state = '', district = '', riskTier = '' } = {}) {
  return (locations || []).filter((l) => {
    if (!l) return false;
    if (state && l.state !== state) return false;
    if (district && l.district !== district) return false;
    if (riskTier) {
      const cat = String(l.risk_category || '').toLowerCase();
      const tier = riskTier.toLowerCase();
      if (tier === 'high+critical') {
        return cat === 'high' || cat === 'critical';
      }
      if (tier === 'low') {
        return cat.includes('low') || cat.includes('plain');
      }
      return cat === tier;
    }
    return true;
  });
}

export function computeRiskCounts(locations) {
  let highCount = 0;
  let modCount = 0;
  let lowCount = 0;
  for (const l of locations || []) {
    if (!l) continue;
    const cat = String(l.risk_category || '');
    if (cat === 'High' || cat === 'Critical') {
      highCount += 1;
    } else if (cat === 'Moderate') {
      modCount += 1;
    } else if (cat.includes('Low') || cat.includes('Plain')) {
      lowCount += 1;
    }
  }
  return { highCount, modCount, lowCount };
}

export function mergeLocationDetail(loc, detail) {
  if (!detail) return loc;
  const base = { ...(loc || {}), ...(detail.location || {}) };
  const sat = detail.satellite;
  const pred = detail.prediction;

  const merged = {
    ...base,
    rainfall_24h: detail.weather && detail.weather.rainfall_24h !== undefined
      ? detail.weather.rainfall_24h
      : base.rainfall_24h,
    vegetation_index: sat && sat.vegetation_index !== undefined ? sat.vegetation_index : base.vegetation_index,
    bare_soil_pct: sat && sat.bare_soil_pct !== undefined ? sat.bare_soil_pct : base.bare_soil_pct,
    snow_cover_pct: sat && sat.snow_cover_pct !== undefined ? sat.snow_cover_pct : base.snow_cover_pct,
    snowmelt_rate: sat && sat.snowmelt_rate !== undefined ? sat.snowmelt_rate : base.snowmelt_rate,
    flood_extent_flag: sat && sat.flood_extent_flag !== undefined ? sat.flood_extent_flag : base.flood_extent_flag,
    fire_detected: sat && sat.fire_detected !== undefined ? sat.fire_detected : base.fire_detected,
    satellite_source: sat?.source !== undefined ? sat.source : base.satellite_source,
    satellite_status: sat?.status || sat?.data_status?.status || base.satellite_status || null,
  };

  if (pred?.status === 'NO_DATA') {
    merged.hazard_index = null;
    merged.risk_category = null;
    merged.flood_index = null;
    merged.flood_risk_category = null;
    merged.key_risk_factors = null;
    merged.factor_of_safety = null;
    merged.model_uncertainty = null;
    merged.risk_source = 'NO_DATA';
    merged.risk_note = pred.reason || 'No observed rainfall available; hazard index not computed.';
  } else if (pred) {
    merged.hazard_index = pred.hazard_index ?? base.hazard_index;
    merged.risk_category = pred.risk_category ?? base.risk_category;
    merged.flood_index = pred.flood_index ?? base.flood_index;
    merged.flood_risk_category = pred.flood_risk_category ?? base.flood_risk_category;
    merged.key_risk_factors = pred.key_risk_factors ?? base.key_risk_factors;
    merged.factor_of_safety = pred.factor_of_safety ?? base.factor_of_safety;
    merged.model_uncertainty = pred.model_uncertainty ?? base.model_uncertainty;
    merged.risk_source = pred.status === 'DEGRADED'
      ? 'DEGRADED_SATELLITE'
      : (pred.hazard_index != null ? 'LIVE_MODEL' : base.risk_source);
    merged.risk_note = pred.reason || (pred.hazard_index != null ? 'Model prediction' : base.risk_note);
  }

  return merged;
}

export function computeLocationRiskState(location, prediction = null, liveWeather = null) {
  if (!location) {
    return {
      isNoData: true,
      hasPrediction: false,
      hazardVal: null,
      prob: null,
      rawCategory: null,
      reasons: [],
      fireHotspotLabel: '--',
    };
  }

  const isNoData = prediction?.status === 'NO_DATA' || (!prediction && location.risk_source === 'NO_DATA');
  const hazardVal = isNoData
    ? null
    : (prediction?.hazard_index ?? location.hazard_index ?? location.risk_probability);
  const hasPrediction = !isNoData && location.has_prediction !== false && hazardVal != null;
  const prob = hasPrediction ? Math.round(hazardVal * 100) : null;
  const rawCategory = isNoData ? null : (prediction?.risk_category || location.risk_category);

  const rain24h = liveWeather?.rainfall_24h ?? location.rainfall_24h;
  const rawSlope = location.slope != null ? Number(location.slope) : null;
  const rawElev = location.elevation != null ? Number(location.elevation) : null;
  const rawBare = location.bare_soil_pct != null ? Number(location.bare_soil_pct) : null;

  const reasons = [];
  if (hasPrediction && prob != null) {
    if (rawSlope != null && !Number.isNaN(rawSlope) && rawSlope >= 28) {
      reasons.push(`steep slope (${rawSlope.toFixed(0)}°)`);
    }
    if (rain24h != null && !Number.isNaN(Number(rain24h))) {
      const rainNum = Number(rain24h);
      if (rainNum >= 40) reasons.push(`saturated rainfall (${rainNum} mm/24h)`);
      else if (rainNum > 10) reasons.push(`active rain (${rainNum} mm)`);
    }
    if (rawBare != null && !Number.isNaN(rawBare) && rawBare >= 25) {
      reasons.push(`exposed bare soil (${rawBare}%)`);
    }
    if (rawElev != null && !Number.isNaN(rawElev) && rawElev >= 1200) {
      reasons.push(`high mountain terrain (${rawElev.toLocaleString()} m)`);
    }
  }

  const fireHotspotLabel = location.fire_detected === true
    ? 'Active Fire'
    : location.fire_detected === false
    ? 'None'
    : (location.farm_change_flag ? 'Farm Detected' : '--');

  return {
    isNoData,
    hasPrediction,
    hazardVal,
    prob,
    rawCategory,
    reasons,
    fireHotspotLabel,
  };
}

export function classifyDataSourceBadge({ source = 'Open-Meteo', status = null, isSample = false } = {}) {
  const srcStr = String(source || 'Unknown');
  const srcLower = srcStr.toLowerCase();
  const statUpper = String(status || '').toUpperCase();

  if (isSample || srcLower.includes('sample')) {
    return {
      badgeStyle: 'bg-amber-50 text-amber-700 border-amber-300 font-semibold',
      label: 'SAMPLE DATA',
    };
  }

  const isOffline = statUpper === 'OFFLINE' || srcLower.includes('offline');
  const isUnavailable =
    isOffline ||
    statUpper === 'NO_DATA' ||
    statUpper === 'PENDING' ||
    statUpper === 'STANDBY' ||
    srcLower.includes('pending') ||
    srcLower.includes('no_data') ||
    srcLower.includes('unavailable');

  if (isUnavailable) {
    return {
      badgeStyle: 'bg-slate-100 text-slate-600 border-slate-300',
      label: isOffline ? 'Feed Offline' : 'Pending / No Data',
    };
  }

  if (srcStr.includes('NASA')) {
    return {
      badgeStyle: 'bg-blue-50 text-blue-700 border-blue-200',
      label: 'NASA GIBS/MODIS',
    };
  }
  if (srcStr.includes('ISRO')) {
    return {
      badgeStyle: 'bg-orange-50 text-orange-700 border-orange-200',
      label: 'ISRO Bhuvan',
    };
  }
  if (srcStr.includes('Copernicus') || srcStr.includes('Sentinel')) {
    return {
      badgeStyle: 'bg-indigo-50 text-indigo-700 border-indigo-200',
      label: 'Sentinel-1/2',
    };
  }
  if (srcStr.includes('Open-Meteo')) {
    return {
      badgeStyle: 'bg-emerald-50 text-emerald-700 border-emerald-200',
      label: 'Open-Meteo Live',
    };
  }

  return {
    badgeStyle: 'bg-slate-100 text-slate-600 border-slate-200',
    label: srcStr,
  };
}

export function deriveForecastDisplay(item) {
  if (!item) return { condition: 'No Data', icon: 'Cloud' };
  if (item.condition) {
    return { condition: item.condition, icon: item.icon || item.condition };
  }
  const rain = item.rainfall_mm ?? item.precipitation_sum;
  if (rain == null) {
    return { condition: 'No Data', icon: 'Cloud' };
  }
  const rainNum = Number(rain);
  if (rainNum >= 30) return { condition: 'Heavy Rain', icon: 'CloudRain' };
  if (rainNum >= 5) return { condition: 'Rain', icon: 'CloudRain' };
  if (rainNum > 0) return { condition: 'Light Rain', icon: 'CloudRain' };
  return { condition: 'Dry / Clear', icon: 'Sun' };
}

export function getSimulationGaugeColor(prob) {
  if (prob >= 80) return '#ef4444';
  if (prob >= 60) return '#f97316';
  if (prob >= 35) return '#eab308';
  return '#10b981';
}

export function getSimulationRiskMessage(prob) {
  if (prob >= 80) {
    return '⚠️ Critical destabilization threshold reached. Immediate slope failure and debris flow imminent under these meteorological conditions.';
  }
  if (prob >= 60) {
    return '⚡ High risk of localized slope failure and road blockage. Geotechnical pore pressures exceeding shear threshold.';
  }
  if (prob >= 35) {
    return '⚠️ Moderate vulnerability. Monitored rainfall infiltration approaching critical saturation limit.';
  }
  return '✅ Stable slope configuration. Soil retention capacity adequate under current simulated loads.';
}
