import { describe, it, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';

import {
  clearApiCache,
  parseCalendarDate,
  predictLandslide,
  fetchLocationDetail,
  runSimulateWhatIf,
  fetchMemoryDiagnosticsStatus,
  triggerSourceIngestion,
} from './services/api.js';

import {
  findDistrictMatch,
  filterLocationsList,
  computeRiskCounts,
  mergeLocationDetail,
  computeLocationRiskState,
  classifyDataSourceBadge,
  deriveForecastDisplay,
  getSimulationGaugeColor,
  getSimulationRiskMessage,
} from './utils/hazardHelpers.js';

describe('services/api.js regression tests', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    clearApiCache();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch;
  });

  it('predictLandslide preserves valid 0 numeric features instead of applying || defaults', async () => {
    let sentBody = null;
    globalThis.fetch = async (_url, opts) => {
      sentBody = JSON.parse(opts.body);
      return {
        ok: true,
        status: 200,
        json: async () => ({ hazard_index: 0.12, risk_category: 'Low' }),
      };
    };

    await predictLandslide({
      latitude: 0,
      longitude: 0,
      elevation: 0,
      slope: 0,
      rainfall_1h: 0,
      rainfall_24h: 0,
      rainfall_7d_cumulative: 0,
      distance_road: 0,
      distance_river: 0,
      historical_landslides: 0,
      snow_cover_pct: 0,
      snowmelt_rate: 0,
      bare_soil_pct: 0,
      vegetation_index: 0,
      farm_change_flag: false,
    });

    assert.equal(sentBody.elevation, 0);
    assert.equal(sentBody.slope, 0);
    assert.equal(sentBody.bare_soil_pct, 0);
    assert.equal(sentBody.vegetation_index, 0);
    assert.equal(sentBody.distance_road, 0);
    assert.equal(sentBody.distance_river, 0);
    assert.equal(sentBody.snow_cover_pct, 0);
    assert.equal(sentBody.snowmelt_rate, 0);
    assert.equal(sentBody.farm_change_flag, false);
  });

  it('fetchLocationDetail forwards data.satellite fields to predictLandslide and does not cache OFFLINE+NO_DATA', async () => {
    let predictPayload = null;
    let detailCalls = 0;

    globalThis.fetch = async (url, opts) => {
      const u = String(url);
      if (u.includes('/api/location/1')) {
        detailCalls += 1;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            location: { id: 1, name: 'Anantnag', latitude: 33.73, longitude: 75.15, elevation: 1600, slope: 28 },
            weather: { status: 'OFFLINE', source: 'Open-Meteo', temperature: null },
            satellite: {
              status: 'FRESH',
              source: 'Copernicus Sentinel-2',
              bare_soil_pct: 0,
              vegetation_index: 0.72,
              snow_cover_pct: 15,
            },
            prediction: { status: 'NO_DATA', hazard_index: null, risk_category: null },
          }),
        };
      }
      if (u.includes('api.open-meteo.com')) {
        return { ok: false, status: 429, json: async () => ({}) };
      }
      if (u.includes('/api/predict')) {
        predictPayload = JSON.parse(opts.body);
        return { ok: true, status: 200, json: async () => ({ hazard_index: 0.2, risk_category: 'Low' }) };
      }
      throw new Error(`Unexpected URL: ${u}`);
    };

    // First call: Open-Meteo 429 -> stays OFFLINE + NO_DATA -> must NOT be cached
    const first = await fetchLocationDetail(1);
    assert.equal(first.weather.status, 'OFFLINE');
    assert.equal(first.prediction.status, 'NO_DATA');
    assert.equal(detailCalls, 1);

    // Second call: since first was not cached, it must hit backend again, and now Open-Meteo succeeds
    globalThis.fetch = async (url, opts) => {
      const u = String(url);
      if (u.includes('/api/location/1')) {
        detailCalls += 1;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            location: { id: 1, name: 'Anantnag', latitude: 33.73, longitude: 75.15, elevation: 1600, slope: 28 },
            weather: { status: 'OFFLINE', source: 'Open-Meteo', temperature: null },
            satellite: {
              status: 'FRESH',
              source: 'Copernicus Sentinel-2',
              bare_soil_pct: 0,
              vegetation_index: 0.72,
              snow_cover_pct: 15,
            },
            prediction: { status: 'NO_DATA', hazard_index: null, risk_category: null },
          }),
        };
      }
      if (u.includes('api.open-meteo.com')) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            current: { time: '2026-12-09T12:00', temperature_2m: 12, relative_humidity_2m: 50, wind_speed_10m: 5, precipitation: 0, weather_code: 0 },
            hourly: { time: ['2026-12-09T11:00'], precipitation: [0], soil_moisture_0_to_1cm: [0.2] },
            daily: { time: ['2026-12-09'], precipitation_sum: [0], weather_code: [0], temperature_2m_max: [15], temperature_2m_min: [4] },
          }),
        };
      }
      if (u.includes('/api/predict')) {
        predictPayload = JSON.parse(opts.body);
        return { ok: true, status: 200, json: async () => ({ hazard_index: 0.15, risk_category: 'Low' }) };
      }
      throw new Error(`Unexpected URL: ${u}`);
    };

    const second = await fetchLocationDetail(1);
    assert.equal(detailCalls, 2);
    assert.equal(second.prediction.status, 'LIVE_MODEL_INFERENCE');
    assert.equal(predictPayload.bare_soil_pct, 0);
    assert.equal(predictPayload.vegetation_index, 0.72);
    assert.equal(predictPayload.snow_cover_pct, 15);
  });

  it('parseCalendarDate parses YYYY-MM-DD as local calendar date without UTC shift', () => {
    const parsed = parseCalendarDate('2026-12-09');
    assert.equal(parsed.getFullYear(), 2026);
    assert.equal(parsed.getMonth(), 11);
    assert.equal(parsed.getDate(), 9);
  });

  it('runSimulateWhatIf offline fallback preserves 0 slider values', async () => {
    globalThis.fetch = async () => {
      throw new Error('offline');
    };

    const res = await runSimulateWhatIf({
      rainfall_intensity: 0,
      soil_moisture: 0,
      slope: 0,
      earthquake_magnitude: 0,
      vegetation_cover: 0,
      duration: 24,
    });

    const slopeItem = res.contributions.find((c) => c.factor === 'Slope Angle');
    const rainItem = res.contributions.find((c) => c.factor === 'Rainfall Intensity');
    const vegItem = res.contributions.find((c) => c.factor === 'Vegetation Cover');
    assert.equal(res.offline, true);
    assert.equal(slopeItem.value, '0°');
    assert.equal(rainItem.value, '0 mm');
    assert.equal(vegItem.value, '0%');
  });

  it('admin endpoints forward X-API-Key and report 401/503 cleanly', async () => {
    let seenHeader = null;
    globalThis.fetch = async (_url, opts) => {
      seenHeader = opts?.headers?.['X-API-Key'] || null;
      return {
        ok: false,
        status: 401,
        json: async () => ({ detail: 'Invalid or missing API key.' }),
      };
    };

    const mem = await fetchMemoryDiagnosticsStatus('secret-test-key');
    assert.equal(seenHeader, 'secret-test-key');
    assert.equal(mem.ok, false);
    assert.equal(mem.status, 401);

    const trig = await triggerSourceIngestion('open_meteo', 'secret-test-key');
    assert.equal(trig.ok, false);
    assert.equal(trig.status, 401);
  });
});

describe('utils/hazardHelpers.js regression tests', () => {
  it('findDistrictMatch scopes by selectedState and requires exact match', () => {
    const locations = [
      { id: 21, name: 'Bilaspur', district: 'Bilaspur', state: 'Himachal Pradesh' },
      { id: 150, name: 'Bilaspur', district: 'Bilaspur', state: 'Chhattisgarh' },
      { id: 200, name: 'East Garo Hills', district: 'East Garo Hills', state: 'Meghalaya' },
    ];
    const match = findDistrictMatch(locations, 'Chhattisgarh', 'Bilaspur');
    assert.equal(match?.id, 150);
    assert.equal(findDistrictMatch(locations, 'Meghalaya', 'Garo'), null);
  });

  it('filterLocationsList and computeRiskCounts align High+Critical filtering and filtered counts', () => {
    const locations = [
      { id: 1, state: 'Sikkim', district: 'East Sikkim', risk_category: 'Critical' },
      { id: 2, state: 'Sikkim', district: 'North Sikkim', risk_category: 'High' },
      { id: 3, state: 'Sikkim', district: 'South Sikkim', risk_category: 'Moderate' },
      { id: 4, state: 'Kerala', district: 'Wayanad', risk_category: 'High' },
    ];

    const sikkim = filterLocationsList(locations, { state: 'Sikkim' });
    assert.equal(sikkim.length, 3);
    assert.deepEqual(computeRiskCounts(sikkim), { highCount: 2, modCount: 1, lowCount: 0 });

    const highCritSikkim = filterLocationsList(locations, { state: 'Sikkim', riskTier: 'High+Critical' });
    assert.equal(highCritSikkim.length, 2);
  });

  it('mergeLocationDetail syncs live model & satellite fields and clears synthetic score on NO_DATA', () => {
    const base = {
      id: 1,
      name: 'Anantnag',
      hazard_index: 0.42,
      risk_category: 'Moderate',
      risk_source: 'TERRAIN_SUSCEPTIBILITY',
      vegetation_index: null,
    };

    const liveSynced = mergeLocationDetail(base, {
      location: { id: 1, name: 'Anantnag' },
      weather: { status: 'LIVE', rainfall_24h: 2.5 },
      satellite: { status: 'FRESH', source: 'Copernicus Sentinel-2', vegetation_index: 0.65, bare_soil_pct: 12, snow_cover_pct: 0 },
      prediction: { status: 'LIVE_MODEL', hazard_index: 0.05, risk_category: 'Low' },
    });
    assert.equal(liveSynced.hazard_index, 0.05);
    assert.equal(liveSynced.risk_category, 'Low');
    assert.equal(liveSynced.vegetation_index, 0.65);
    assert.equal(liveSynced.snow_cover_pct, 0);
    assert.equal(liveSynced.rainfall_24h, 2.5);

    const noDataSynced = mergeLocationDetail(base, {
      location: { id: 1, name: 'Anantnag' },
      weather: { status: 'OFFLINE', rainfall_24h: null },
      satellite: { status: 'NO_DATA', source: 'pending — ISRO Bhoonidhi' },
      prediction: { status: 'NO_DATA', hazard_index: null, risk_category: null, reason: 'No observed rainfall available' },
    });
    assert.equal(noDataSynced.hazard_index, null);
    assert.equal(noDataSynced.risk_category, null);
    assert.equal(noDataSynced.risk_source, 'NO_DATA');
  });

  it('computeLocationRiskState masks NO_DATA terrain heuristic, checks numeric elevation >= 1200, and formats null fire_detected as --', () => {
    const loc = {
      id: 1,
      elevation: 1600,
      slope: 30,
      hazard_index: 0.42,
      risk_category: 'Moderate',
      risk_source: 'TERRAIN_SUSCEPTIBILITY',
      fire_detected: null,
    };

    const noDataState = computeLocationRiskState(loc, { status: 'NO_DATA', hazard_index: null });
    assert.equal(noDataState.isNoData, true);
    assert.equal(noDataState.hasPrediction, false);
    assert.equal(noDataState.prob, null);
    assert.equal(noDataState.fireHotspotLabel, '--');

    const liveState = computeLocationRiskState(loc, { status: 'LIVE', hazard_index: 0.65, risk_category: 'High' }, { rainfall_24h: 50 });
    assert.equal(liveState.hasPrediction, true);
    assert.equal(liveState.prob, 65);
    assert.ok(liveState.reasons.some((r) => r.includes('high mountain terrain')));
  });

  it('classifyDataSourceBadge never labels OFFLINE Open-Meteo or pending ISRO as live/active', () => {
    const offlineMeteo = classifyDataSourceBadge({ source: 'Open-Meteo', status: 'OFFLINE' });
    assert.equal(offlineMeteo.label, 'Feed Offline');

    const pendingIsro = classifyDataSourceBadge({
      source: 'pending — ISRO Bhoonidhi / NISAR / Sentinel-1 / Resourcesat / Sentinel-2 (M4)',
      status: 'NO_DATA',
    });
    assert.equal(pendingIsro.label, 'Pending / No Data');

    const liveMeteo = classifyDataSourceBadge({ source: 'Open-Meteo', status: 'LIVE' });
    assert.equal(liveMeteo.label, 'Open-Meteo Live');
  });

  it('deriveForecastDisplay derives Rain/CloudRain icon on rainy days when condition is null', () => {
    assert.deepEqual(deriveForecastDisplay({ condition: null, rainfall_mm: 19.1 }), {
      condition: 'Rain',
      icon: 'CloudRain',
    });
    assert.deepEqual(deriveForecastDisplay({ condition: null, rainfall_mm: 40.0 }), {
      condition: 'Heavy Rain',
      icon: 'CloudRain',
    });
    assert.deepEqual(deriveForecastDisplay({ condition: null, rainfall_mm: null }), {
      condition: 'No Data',
      icon: 'Cloud',
    });
  });

  it('SimulationModal thresholds treat 35-39% as Moderate (#eab308) matching backend >= 0.35', () => {
    assert.equal(getSimulationGaugeColor(35), '#eab308');
    assert.equal(getSimulationGaugeColor(39), '#eab308');
    assert.equal(getSimulationGaugeColor(34), '#10b981');
    assert.ok(getSimulationRiskMessage(35).includes('Moderate'));
  });
});
