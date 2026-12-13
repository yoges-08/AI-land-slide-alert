const ENV = import.meta.env || {};
const BACKEND_URL = ENV.VITE_API_BASE_URL || (ENV.PROD ? 'https://ai-land-slide-alert.onrender.com' : '');
const API_BASE = BACKEND_URL ? `${BACKEND_URL.replace(/\/+$/, '')}/api` : '/api';

// Enforce at most 1 identical read request per 5 minutes to protect Render uptime & external API quotas
const CACHE_TTL_MS = 5 * 60 * 1000;
const _RESPONSE_CACHE = new Map();
const _IN_FLIGHT = new Map();

export function clearApiCache() {
  _RESPONSE_CACHE.clear();
}

async function fetchWithWakeRetry(url, options = {}, timeoutMs = 45000, retries = 1) {
  const method = (options.method || 'GET').toUpperCase();
  const canRetry = method === 'GET' || method === 'HEAD';

  for (let attempt = 0; attempt <= (canRetry ? retries : 0); attempt++) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const res = await fetch(url, { ...options, signal: controller.signal });
      clearTimeout(timer);
      if (canRetry && attempt < retries && [502, 503, 504].includes(res.status)) {
        await new Promise((r) => setTimeout(r, 2500));
        continue;
      }
      return res;
    } catch (err) {
      clearTimeout(timer);
      if (canRetry && attempt < retries) {
        await new Promise((r) => setTimeout(r, 2500));
        continue;
      }
      throw err;
    }
  }
}

export function parseCalendarDate(dtStr) {
  if (!dtStr) return new Date(NaN);
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(dtStr).trim());
  if (match) {
    return new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  }
  return new Date(dtStr);
}

async function cachedFetch(cacheKey, fetcher, { ttlMs = CACHE_TTL_MS, forceRefresh = false, isCacheable = null } = {}) {
  const now = Date.now();
  if (!forceRefresh) {
    const cached = _RESPONSE_CACHE.get(cacheKey);
    if (cached && now - cached.ts < ttlMs) {
      return cached.value;
    }
    if (_IN_FLIGHT.has(cacheKey)) {
      return _IN_FLIGHT.get(cacheKey);
    }
  }

  const promise = (async () => {
    try {
      const value = await fetcher();
      const valid = isCacheable
        ? isCacheable(value)
        : (Array.isArray(value) ? value.length > 0 : Boolean(value));
      if (valid) {
        _RESPONSE_CACHE.set(cacheKey, { ts: Date.now(), value });
      }
      return value;
    } finally {
      _IN_FLIGHT.delete(cacheKey);
    }
  })();

  if (!forceRefresh) {
    _IN_FLIGHT.set(cacheKey, promise);
  }
  return promise;
}

export async function fetchLocations(state = '', district = '', risk = '', forceRefresh = false) {
  const key = `locs:${state}:${district}:${risk}`;
  return cachedFetch(
    key,
    async () => {
      try {
        const params = new URLSearchParams();
        if (state) params.append('state', state);
        if (district) params.append('district', district);
        if (risk) params.append('risk', risk);
        const url = `${API_BASE}/locations${params.toString() ? `?${params.toString()}` : ''}`;
        const res = await fetchWithWakeRetry(url);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Locations fetch error:', err);
        return [];
      }
    },
    { forceRefresh }
  );
}

export async function fetchHierarchy(forceRefresh = false) {
  return cachedFetch(
    'hierarchy',
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/hierarchy`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Hierarchy fetch error:', err);
        return [];
      }
    },
    { forceRefresh }
  );
}

const WMO_MAP = {
  0: ['Clear sky', 'Sun'],
  1: ['Mainly clear', 'SunMedium'],
  2: ['Partly cloudy', 'CloudSun'],
  3: ['Overcast', 'Cloud'],
  45: ['Foggy', 'CloudFog'],
  48: ['Depositing rime fog', 'CloudFog'],
  51: ['Light drizzle', 'CloudDrizzle'],
  53: ['Moderate drizzle', 'CloudDrizzle'],
  55: ['Dense drizzle', 'CloudDrizzle'],
  61: ['Slight rain', 'CloudRain'],
  63: ['Moderate rain', 'CloudRain'],
  65: ['Heavy rain', 'CloudRainWind'],
  71: ['Slight snow', 'CloudSnow'],
  73: ['Moderate snow', 'CloudSnow'],
  75: ['Heavy snow', 'Snowflake'],
  80: ['Slight rain showers', 'CloudRain'],
  81: ['Moderate rain showers', 'CloudRain'],
  82: ['Violent rain showers', 'CloudRainWind'],
  95: ['Thunderstorm', 'CloudLightning'],
  96: ['Thunderstorm with hail', 'CloudLightning'],
  99: ['Heavy thunderstorm with hail', 'CloudLightning'],
};

export async function fetchDirectOpenMeteo(lat, lon, forceRefresh = false) {
  const key = `meteo:${Number(lat).toFixed(2)}:${Number(lon).toFixed(2)}`;
  return cachedFetch(
    key,
    async () => {
      try {
        const url = `https://api.open-meteo.com/v1/forecast?latitude=${lat}&longitude=${lon}&current=temperature_2m,relative_humidity_2m,precipitation,rain,weather_code,wind_speed_10m&hourly=precipitation,rain,soil_moisture_0_to_1cm,soil_temperature_0cm,cloud_cover&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,precipitation_probability_max&timezone=Asia%2FKolkata&past_days=6&forecast_days=6`;
        const res = await fetchWithWakeRetry(url, {}, 20000, 0);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = await res.json();

    const current = data.current || {};
    const daily = data.daily || {};
    const hourly = data.hourly || {};

    const wmoCode = current.weather_code ?? 0;
    const [condText, icon] = WMO_MAP[wmoCode] || ['Clear sky', 'Sun'];

    // D3 Fix: Strictly sum observed hours ending at current time (past 24h only)
    const hourlyTimes = hourly.time || [];
    const hourlyPrecip = hourly.precipitation || [];
    const hourlySoil = hourly.soil_moisture_0_to_1cm || [];
    const nowIso = current.time || new Date().toISOString();
    const nowMs = new Date(nowIso).getTime();
    const windowStartMs = nowMs - (24 * 3600 * 1000);

    let rainfall24hSum = 0;
    let latestSoilMoisture = null;
    for (let i = 0; i < hourlyTimes.length; i++) {
      const t = new Date(hourlyTimes[i]).getTime();
      if (t > windowStartMs && t <= nowMs) {
        rainfall24hSum += Number(hourlyPrecip[i]) || 0;
      }
      if (t <= nowMs && hourlySoil[i] != null) {
        latestSoilMoisture = Math.round(Number(hourlySoil[i]) * 100);
      }
    }
    const rainfall24h = Math.round(rainfall24hSum * 10) / 10;

    // 7-day trend: past 7 days up to and including today
    const dailyTimes = daily.time || [];
    const dailyPrecip = daily.precipitation_sum || [];
    const todayDateStr = nowIso.slice(0, 10);
    let todayIdx = dailyTimes.findIndex((d) => d && d.startsWith(todayDateStr));
    if (todayIdx === -1) todayIdx = Math.min(6, dailyTimes.length - 1);

    const rainfallTrend7d = [];
    const startIdx = Math.max(0, todayIdx - 6);
    for (let i = startIdx; i <= todayIdx; i++) {
      const dtStr = dailyTimes[i];
      const d = parseCalendarDate(dtStr);
      const formattedDate = !isNaN(d.getTime()) ? d.toLocaleDateString('en-US', { month: 'short', day: 'numeric' }) : dtStr;
      rainfallTrend7d.push({
        date: formattedDate,
        iso_date: dtStr,
        rainfall_mm: dailyPrecip[i] != null ? Math.round(dailyPrecip[i] * 10) / 10 : 0,
      });
    }

    const rainfall7d = Math.round((rainfallTrend7d.reduce((a, b) => a + (b.rainfall_mm ?? 0), 0)) * 10) / 10;

    // 5-day forecast starting today / tomorrow
    const forecast5d = [];
    const dailyCodes = daily.weather_code || [];
    const dailyMax = daily.temperature_2m_max || [];
    const dailyMin = daily.temperature_2m_min || [];
    for (let i = todayIdx; i < Math.min(todayIdx + 5, dailyTimes.length); i++) {
      const dtStr = dailyTimes[i];
      const offset = i - todayIdx;
      const d = parseCalendarDate(dtStr);
      const dayName = offset === 0 ? 'Today' : offset === 1 ? 'Tomorrow' : (!isNaN(d.getTime()) ? d.toLocaleDateString('en-US', { weekday: 'short' }) : `Day ${offset}`);
      const code = dailyCodes[i] ?? 0;
      const [fCond, fIcon] = WMO_MAP[code] || ['Clear', 'Sun'];
      forecast5d.push({
        day: dayName,
        date: dtStr,
        condition: fCond,
        icon: fIcon,
        temp_max: dailyMax[i] != null ? Math.round(dailyMax[i]) : 30,
        temp_min: dailyMin[i] != null ? Math.round(dailyMin[i]) : 20,
        rainfall_mm: dailyPrecip[i] != null ? Math.round(dailyPrecip[i] * 10) / 10 : 0,
        precipitation_sum: dailyPrecip[i] ?? 0,
      });
    }

    return {
      status: 'LIVE',
      source: 'Open-Meteo Live',
      temperature: current.temperature_2m != null ? Math.round(current.temperature_2m * 10) / 10 : 26.5,
      humidity: current.relative_humidity_2m ?? 65,
      wind_speed: current.wind_speed_10m != null ? Math.round(current.wind_speed_10m * 10) / 10 : 12.0,
      rainfall_1h: current.precipitation != null ? Math.round(current.precipitation * 10) / 10 : 0.0,
      rainfall_24h: rainfall24h,
      rainfall_7d_cumulative: rainfall7d,
      soil_moisture_pct: latestSoilMoisture,
      weather_code: wmoCode,
      condition_text: condText,
      icon_name: icon,
      rainfall_trend_7d: rainfallTrend7d,
      forecast_5d: forecast5d,
      observed: {
        rainfall_1h: current.precipitation ?? 0.0,
        rainfall_24h: rainfall24h,
        rainfall_7d_cumulative: rainfall7d,
        soil_moisture_pct: latestSoilMoisture,
      },
      last_updated: new Date().toISOString(),
    };
      } catch (err) {
        console.warn('Direct Open-Meteo client fetch error:', err);
        return null;
      }
    },
    { forceRefresh }
  );
}

export async function predictLandslide(features) {
  try {
    const payload = {
      latitude: features.latitude ?? 27.33,
      longitude: features.longitude ?? 88.61,
      elevation: features.elevation ?? 1650.0,
      slope: features.slope ?? 25.0,
      rainfall_1h: features.rainfall_1h ?? 0.0,
      rainfall_24h: features.rainfall_24h ?? 0.0,
      rainfall_7d_cumulative: features.rainfall_7d_cumulative ?? 0.0,
      rainfall_intensity: features.rainfall_intensity ?? features.rainfall_1h ?? 0.0,
      soil_type: features.soil_type || 'Clay Loam',
      geology: features.geology || 'Sedimentary',
      distance_road: features.distance_road ?? 200.0,
      distance_river: features.distance_river ?? 500.0,
      historical_landslides: features.historical_landslides ?? 0,
      aspect: features.aspect || 'N',
      land_cover: features.land_cover || 'Dense Forest',
      snow_cover_pct: features.snow_cover_pct ?? 0.0,
      snowmelt_rate: features.snowmelt_rate ?? 0.0,
      bare_soil_pct: features.bare_soil_pct ?? 10.0,
      vegetation_index: features.vegetation_index ?? 0.6,
      farm_change_flag: features.farm_change_flag ?? false,
    };
    const res = await fetch(`${API_BASE}/predict`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Predict API error:', err);
    return null;
  }
}

export async function fetchLocationDetail(locId, fallbackLoc = null, forceRefresh = false) {
  return cachedFetch(
    `loc:${locId}`,
    async () => {
      try {
        let data = null;
        try {
          const res = await fetchWithWakeRetry(`${API_BASE}/location/${locId}`);
          if (res.ok) {
            data = await res.json();
          }
        } catch (netErr) {
          console.warn(`Backend fetch failed for location ${locId}:`, netErr);
        }

        if (!data && fallbackLoc) {
          data = {
            location: fallbackLoc,
            weather: null,
            satellite: { data_status: { status: 'STANDBY', source: 'NASA/Copernicus' } },
            prediction: null
          };
        }

        if (data && data.location) {
          // If backend weather was rate-limited (OFFLINE) on Render, fetch direct live weather
          if (!data.weather || data.weather.status === 'OFFLINE' || data.weather.temperature == null) {
            const directWeather = await fetchDirectOpenMeteo(data.location.latitude, data.location.longitude, forceRefresh);
            if (directWeather) {
              data.weather = directWeather;

              // Trigger real ML model inference via /api/predict using observed physical & satellite features
              try {
                const satFeatures = {};
                if (data.satellite) {
                  for (const key of ['snow_cover_pct', 'snowmelt_rate', 'bare_soil_pct', 'vegetation_index', 'farm_change_flag']) {
                    if (data.satellite[key] != null) {
                      satFeatures[key] = data.satellite[key];
                    }
                  }
                }
                const prediction = await predictLandslide({
                  ...data.location,
                  ...satFeatures,
                  ...directWeather,
                  rainfall_1h: directWeather.rainfall_1h,
                  rainfall_24h: directWeather.rainfall_24h,
                  rainfall_7d_cumulative: directWeather.rainfall_7d_cumulative,
                });
                if (prediction) {
                  data.prediction = {
                    hazard_index: prediction.hazard_index,
                    risk_category: prediction.risk_category,
                    flood_index: prediction.flood_index,
                    flood_risk_category: prediction.flood_risk_category,
                    key_risk_factors: prediction.key_risk_factors,
                    factor_of_safety: prediction.factor_of_safety,
                    model_uncertainty: prediction.model_uncertainty,
                    top_factors: prediction.top_factors,
                    shap_values: prediction.shap_values,
                    status: 'LIVE_MODEL_INFERENCE',
                    inputs: {
                      weather: { status: 'LIVE', source: 'Open-Meteo Live Telemetry' },
                      satellite: data.satellite?.data_status || {
                        status: data.satellite?.status || 'STANDBY',
                        source: data.satellite?.source || 'NASA/Copernicus',
                      }
                    }
                  };
                }
              } catch (predErr) {
                console.warn('Prediction inference error:', predErr);
              }
            }
          }
        }
        return data;
      } catch (err) {
        console.warn(`Location detail fetch error for id ${locId}:`, err);
        return null;
      }
    },
    {
      forceRefresh,
      isCacheable: (value) => {
        if (!value) return false;
        const weatherOffline = !value.weather || value.weather.status === 'OFFLINE';
        const predNoData = !value.prediction || value.prediction.status === 'NO_DATA';
        return !(weatherOffline && predNoData);
      },
    }
  );
}

export async function fetchWeather(lat, lon) {
  try {
    const res = await fetchWithWakeRetry(`${API_BASE}/weather/${lat}/${lon}`);
    if (res.ok) {
      const data = await res.json();
      if (data && data.status !== 'OFFLINE' && data.temperature != null) {
        return data;
      }
    }
  } catch (err) {
    console.warn('Backend weather fetch error, trying direct Open-Meteo:', err);
  }
  return await fetchDirectOpenMeteo(lat, lon);
}

export async function fetchAlerts(limit = 10, forceRefresh = false) {
  return cachedFetch(
    `alerts:${limit}`,
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/alerts?limit=${limit}`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Alerts fetch error:', err);
        return [];
      }
    },
    { forceRefresh }
  );
}

export async function runSimulation(simData) {
  try {
    const res = await fetch(`${API_BASE}/simulation`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(simData),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Simulation error:', err);
    return null;
  }
}

export async function runSimulateWhatIf(sliderData) {
  try {
    const res = await fetch(`${API_BASE}/simulate`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(sliderData),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Interactive simulation fetch error, computing offline fallback:', err);
    const rainfall = Number(sliderData.rainfall_intensity ?? 80);
    const soil = Number(sliderData.soil_moisture ?? 50);
    const slope = Number(sliderData.slope ?? 30);
    const eq = Number(sliderData.earthquake_magnitude ?? 0);
    const veg = Number(sliderData.vegetation_cover ?? 50);
    const duration = Number(sliderData.duration ?? 24);

    const slopeFactor = Math.min(1.0, Math.max(0.0, (slope - 5.0) / 42.0));
    const rainLoad = Math.min(1.0, (rainfall * Math.pow(duration / 24.0, 0.5)) / 260.0);
    const soilFactor = Math.min(1.0, Math.max(0.0, (soil - 15.0) / 80.0));
    const porePressureCoupling = (soilFactor * rainLoad * slopeFactor) * 0.45;
    const seismicFactor = eq >= 2.0 ? Math.min(0.35, Math.max(0.0, (eq - 2.0) * 0.08)) : 0.0;
    const vegProtection = (veg / 100.0) * 0.22;

    const rawHazard = (slopeFactor * 0.32) + (rainLoad * 0.30) + (soilFactor * 0.15) + porePressureCoupling + seismicFactor - vegProtection;
    const prob = Math.round(Math.min(0.98, Math.max(0.02, rawHazard)) * 1000) / 1000;
    const riskLevel = prob >= 0.80 ? 'Critical' : (prob >= 0.60 ? 'High' : (prob >= 0.35 ? 'Moderate' : 'Low'));

    const rainContrib = Math.round((rainLoad * 0.30 + porePressureCoupling * 0.5) * 1000) / 1000;
    const soilContrib = Math.round((soilFactor * 0.15 + porePressureCoupling * 0.5) * 1000) / 1000;
    const slopeContrib = Math.round((slopeFactor * 0.32) * 1000) / 1000;
    const eqContrib = Math.round(seismicFactor * 1000) / 1000;
    const vegContrib = Math.round(-vegProtection * 1000) / 1000;
    const durContrib = Math.round(Math.min(0.12, (duration / 72.0) * 0.12) * 1000) / 1000;

    return {
      offline: true,
      probability: prob,
      hazard_index: prob,
      risk_level: riskLevel,
      risk_category: riskLevel,
      shap_values: {
        rainfall_intensity: rainContrib,
        soil_moisture: soilContrib,
        slope_angle: slopeContrib,
        earthquake_magnitude: eqContrib,
        vegetation_cover: vegContrib,
        rainfall_duration: durContrib,
      },
      contributions: [
        { factor: 'Rainfall Intensity', value: `${rainfall} mm`, contribution: rainContrib, is_positive: rainContrib > 0, description: 'Precipitation volume saturation' },
        { factor: 'Slope Angle', value: `${slope}°`, contribution: slopeContrib, is_positive: slopeContrib > 0, description: 'Gravitational shear stress' },
        { factor: 'Soil Moisture', value: `${soil}%`, contribution: soilContrib, is_positive: soilContrib > 0, description: 'Pore water hydrostatic pressure' },
        { factor: 'Vegetation Cover', value: `${veg}%`, contribution: vegContrib, is_positive: false, description: 'Root cohesion & soil retention (Protective)' },
        { factor: 'Earthquake Magnitude', value: `${eq} M`, contribution: eqContrib, is_positive: eqContrib > 0, description: 'Ground acceleration trigger' },
        { factor: 'Rainfall Duration', value: `${duration} hrs`, contribution: durContrib, is_positive: durContrib > 0, description: 'Cumulative infiltration exposure' },
      ],
      disclaimer: 'Advisory only. Follow IMD / NDMA guidance.',
      timestamp: new Date().toISOString()
    };
  }
}


export async function fetchModelInfo(forceRefresh = false) {
  return cachedFetch(
    'modelInfo',
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/model/info`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Model info fetch error:', err);
        return null;
      }
    },
    { forceRefresh }
  );
}

export async function exportReport(locId) {
  try {
    const res = await fetch(`${API_BASE}/export/report/${locId}`);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Report export error:', err);
    return null;
  }
}

export async function sendAssistantChat(message, currentLocation = null, history = []) {
  try {
    const res = await fetch(`${API_BASE}/assistant/chat`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        message,
        current_location: currentLocation,
        history: history.map((h) => ({ role: h.role, content: h.content })),
      }),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Assistant chat error:', err);
    return {
      reply: '⚠️ Unable to connect to LANDSAFE-NER Assistant backend. Please verify your connection or retry shortly.',
      sources: ['Local Fallback'],
      tools_used: [],
      timestamp_ist: new Date().toLocaleTimeString('en-IN', { timeZone: 'Asia/Kolkata' }),
      advisory: 'Advisory only. IMD, NDMA and NCS are the sole official warning authorities in India.',
    };
  }
}

export async function fetchNotificationLog(limit = 50) {
  try {
    const res = await fetch(`${API_BASE}/notifications/log?limit=${limit}`);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Notification log fetch error, returning demo fallback:', err);
    return {
      notifications: [
        {
          id: 'demo-1',
          phone_number: '+91 98765 43210',
          district: 'Wayanad',
          risk_level: 'Critical',
          risk_score: 88,
          status: 'DEMO_DELIVERED',
          message: '🚨 LANDSAFE-NER ALERT\nDistrict: Wayanad\nRisk Level: Critical (88%)\nAction: Evacuate to nearest shelter immediately\nTime: 14:30 IST\n⚠️ Follow NDMA/IMD.',
          timestamp_ist: '14:30 IST (Demo)'
        }
      ],
      total_dispatched: 1,
      demo_mode: true
    };
  }
}

export async function subscribeNotification(phone, district = 'All Districts', name = 'Citizen') {
  try {
    const res = await fetch(`${API_BASE}/notifications/subscribe`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ phone_number: phone, district, name }),
    });
    if (res.status === 422) {
      return { success: false, message: 'Please enter a valid phone number (for example +91 98765 43210).' };
    }
    if (res.status === 429) {
      return { success: false, message: 'Too many attempts. Please try again later.' };
    }
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Subscribe error:', err);
    // Never report success when the server did not confirm the registration.
    return { success: false, message: 'Could not register right now. Please try again.' };
  }
}

export async function sendTestNotification(phone, district = 'Wayanad') {
  try {
    const res = await fetch(`${API_BASE}/notifications/test`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ phone_number: phone, district }),
    });
    if (res.status === 422) {
      return { success: false, message: 'Please enter a valid phone number (for example +91 98765 43210).' };
    }
    if (res.status === 429 || res.status === 401) {
      return { success: false, message: 'Test alert is not available right now.' };
    }
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    console.warn('Test alert error:', err);
    return { success: false, message: 'Could not send the test alert. Please try again.' };
  }
}

export async function fetchEvacuationPlan(districtId, forceRefresh = false) {
  return cachedFetch(
    `evac:${districtId}`,
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/evacuation/${districtId}`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Evacuation plan fetch error:', err);
        return null;
      }
    },
    { forceRefresh }
  );
}

export async function fetchHistory(locId, forceRefresh = false) {
  return cachedFetch(
    `history:${locId}`,
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/history/${locId}`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('History fetch error:', err);
        return null;
      }
    },
    { forceRefresh }
  );
}

export async function fetchSources(forceRefresh = false) {
  return cachedFetch(
    'sources',
    async () => {
      try {
        const res = await fetchWithWakeRetry(`${API_BASE}/sources`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return await res.json();
      } catch (err) {
        console.warn('Sources fetch error:', err);
        return null;
      }
    },
    { forceRefresh }
  );
}

export async function triggerSourceIngestion(sourceId, adminKey = '') {
  try {
    const headers = adminKey ? { 'X-API-Key': adminKey } : {};
    const res = await fetch(`${API_BASE}/sources/${encodeURIComponent(sourceId)}/trigger`, {
      method: 'POST',
      headers,
    });
    const data = await res.json().catch(() => ({}));
    return { ok: res.ok, status: res.status, data };
  } catch (err) {
    return { ok: false, status: 0, data: { detail: String(err) } };
  }
}

export async function fetchMemoryDiagnosticsStatus(adminKey = '') {
  try {
    const headers = adminKey ? { 'X-API-Key': adminKey } : {};
    const res = await fetch(`${API_BASE}/debug/memory`, { headers });
    const data = await res.json().catch(() => null);
    if (!res.ok) {
      return {
        ok: false,
        status: res.status,
        data: null,
        detail: data?.detail || `HTTP ${res.status}`,
      };
    }
    return { ok: true, status: res.status, data };
  } catch (err) {
    console.warn('Memory diagnostics fetch error:', err);
    return { ok: false, status: 0, data: null, detail: String(err) };
  }
}

export async function fetchMemoryDiagnostics(adminKey = '') {
  const res = await fetchMemoryDiagnosticsStatus(adminKey);
  return res.data;
}

export function subscribeEventsStream(onAlertUpdate, onError = null) {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  const source = new EventSource(`${API_BASE}/events/stream`);
  const handleUpdate = (event) => {
    try {
      const payload = JSON.parse(event.data);
      onAlertUpdate?.(payload);
    } catch (err) {
      console.warn('Failed to parse SSE alert_update payload:', err);
    }
  };
  source.addEventListener('alert_update', handleUpdate);
  if (onError) {
    source.onerror = onError;
  }
  return () => {
    source.removeEventListener('alert_update', handleUpdate);
    source.close();
  };
}

export function exportReportPdfUrl(locId) {
  return `${API_BASE}/export/report/${locId}/pdf`;
}

