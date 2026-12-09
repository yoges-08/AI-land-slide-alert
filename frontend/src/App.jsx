import React, { useState, useEffect, useRef } from 'react';
import Sidebar from './components/Sidebar';
import TopHeader from './components/TopHeader';
import StatCard from './components/StatCard';
import WeatherCard from './components/WeatherCard';
import ForecastCard from './components/ForecastCard';
import LocationDetails from './components/LocationDetails';
import AlertList from './components/AlertList';
import RiskMap from './components/RiskMap';
import RiskDistributionChart from './components/RiskDistributionChart';
import RainfallChart from './components/RainfallChart';
import HighRiskTable from './components/HighRiskTable';
import EarlyWarningBanner from './components/EarlyWarningBanner';
import SimulationModal from './components/SimulationModal';
import ShapExplanationModal from './components/ShapExplanationModal';
import AiAssistantPanel from './components/AiAssistantPanel';
import NotificationPanel from './components/NotificationPanel';
import EvacuationPanel from './components/EvacuationPanel';
import DisclaimerFooter from './components/DisclaimerFooter';
import DataSourceTag from './components/DataSourceTag';
import {
  mergeLocationDetail,
  findDistrictMatch,
  filterLocationsList,
  computeRiskCounts,
} from './utils/hazardHelpers';

import {
  fetchLocations,
  fetchHierarchy,
  fetchLocationDetail,
  fetchAlerts,
  fetchWeather,
  fetchDirectOpenMeteo,
  exportReport,
  exportReportPdfUrl,
  fetchHistory,
  fetchSources,
  triggerSourceIngestion,
  fetchMemoryDiagnosticsStatus,
  fetchModelInfo,
  subscribeEventsStream,
  clearApiCache
} from './services/api';

import {
  Filter,
  Download,
  Bell,
  RefreshCw,
  Layers,
  MapPin,
  TrendingUp,
  AlertTriangle,
  Globe2,
  ChevronRight,
  Sparkles,
  FileText,
  Database,
  Activity,
  Server,
  ShieldCheck,
  Play
} from 'lucide-react';

export default function App() {
  const [activeTab, setActiveTab] = useState('dashboard');
  const [locations, setLocations] = useState([]);
  const [hierarchy, setHierarchy] = useState([]);
  const [selectedLocation, setSelectedLocation] = useState(null);
  const [locationDetail, setLocationDetail] = useState(null);
  const [liveWeather, setLiveWeather] = useState(null);
  const [alerts, setAlerts] = useState([]);
  const [loading, setLoading] = useState(true);
  const [backendError, setBackendError] = useState(false);

  // Hierarchical State & District Filter
  const [selectedState, setSelectedState] = useState('');
  const [selectedDistrict, setSelectedDistrict] = useState('');
  const [selectedRiskTier, setSelectedRiskTier] = useState('');

  // Modals and Drawer state
  const [isSimulationOpen, setIsSimulationOpen] = useState(false);
  const [isAnalysisOpen, setIsAnalysisOpen] = useState(false);
  const [isAiAssistantOpen, setIsAiAssistantOpen] = useState(false);
  const [isEvacuationOpen, setIsEvacuationOpen] = useState(false);
  const [evacuationRoute, setEvacuationRoute] = useState(null);
  const [safeShelters, setSafeShelters] = useState([]);

  // Historical Data & Settings state
  const [historyData, setHistoryData] = useState(null);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [sourcesData, setSourcesData] = useState(null);
  const [memoryData, setMemoryData] = useState(null);
  const [modelMeta, setModelMeta] = useState(null);
  const [triggeringSource, setTriggeringSource] = useState(null);
  const [sourceMsg, setSourceMsg] = useState(null);
  const [adminKey, setAdminKey] = useState('');
  const [memoryError, setMemoryError] = useState(null);
  const [thresholdAlert, setThresholdAlert] = useState(null);

  // Global Keyboard Shortcuts (Ctrl/Cmd+K to toggle AI, Escape to close)
  useEffect(() => {
    const handleGlobalKeyDown = (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setIsAiAssistantOpen((prev) => !prev);
      } else if (e.key === 'Escape' && isAiAssistantOpen) {
        setIsAiAssistantOpen(false);
      }
    };
    window.addEventListener('keydown', handleGlobalKeyDown);
    return () => window.removeEventListener('keydown', handleGlobalKeyDown);
  }, [isAiAssistantOpen]);

  // Active request refs to prevent race conditions during rapid district switching
  const activeReqRef = useRef(0);
  const activeHistoryReqRef = useRef(0);

  // Initial Load and Reconnect
  const loadAllData = async (forceRefresh = false) => {
    if (forceRefresh) {
      clearApiCache();
    }
    setLoading(true);
    try {
      const [locs, hier, alertList] = await Promise.all([
        fetchLocations('', '', '', forceRefresh),
        fetchHierarchy(forceRefresh),
        fetchAlerts(8, forceRefresh)
      ]);

      if (!locs || locs.length === 0) {
        setBackendError(true);
      } else {
        setBackendError(false);
      }

      // Compute physical geomorphological susceptibility baseline for all locations
      const enrichedLocs = (locs || []).map((l) => {
        let riskCat = l.risk_category;
        let hazIdx = l.hazard_index;
        if (!riskCat) {
          if (l.has_prediction === false) {
            riskCat = 'Low (Plain)';
            hazIdx = 0.08;
          } else {
            const slopeDeg = Number(l.slope) || 0;
            const elevM = Number(l.elevation) || 0;
            // GSI / NDMA Multi-Criteria Terrain Susceptibility Model
            const slopeScore = Math.min(1.0, Math.max(0.0, (slopeDeg - 5.0) / 40.0));
            const elevScore = Math.min(1.0, Math.max(0.0, (elevM - 300.0) / 3200.0));
            const lsi = Math.round(((slopeScore * 0.70) + (elevScore * 0.30)) * 100) / 100;

            hazIdx = Math.min(0.92, Math.max(0.08, lsi));
            if (hazIdx >= 0.80) {
              riskCat = 'Critical';
            } else if (hazIdx >= 0.60) {
              riskCat = 'High';
            } else if (hazIdx >= 0.35) {
              riskCat = 'Moderate';
            } else {
              riskCat = 'Low';
            }
          }
        }
        return {
          ...l,
          risk_category: riskCat,
          hazard_index: hazIdx,
          risk_source: l.risk_category ? (l.risk_source || 'LIVE_MODEL') : 'TERRAIN_SUSCEPTIBILITY',
          risk_note: l.risk_category ? 'Model prediction' : 'Based on terrain slope/elevation only. Click for live prediction.',
        };
      });

      setLocations(enrichedLocs);
      setHierarchy(hier || []);
      setAlerts(alertList || []);

      // Default selected location: Gangtok (or first high-hazard location)
      const defaultLoc = enrichedLocs.find((l) => l.name === 'Gangtok' || l.district === 'East Sikkim') || enrichedLocs[0];
      if (defaultLoc) {
        setSelectedLocation(defaultLoc);
        loadDetailForLocation(defaultLoc.id, defaultLoc, forceRefresh);
      }
    } catch (err) {
      console.error('Initial data load error:', err);
      setBackendError(true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadAllData();
    const unsubscribe = subscribeEventsStream((payload) => {
      if (Array.isArray(payload?.alerts)) {
        setAlerts(payload.alerts);
      }
    });
    return () => unsubscribe();
  }, []);

  // Load Historical Data tab when active or location changes
  useEffect(() => {
    setHistoryData(null);
    if (activeTab !== 'history' || !selectedLocation?.id) {
      setHistoryLoading(false);
      return;
    }
    let cancelled = false;
    const hReqId = ++activeHistoryReqRef.current;
    setHistoryLoading(true);
    fetchHistory(selectedLocation.id)
      .then((res) => {
        if (!cancelled && activeHistoryReqRef.current === hReqId) {
          setHistoryData(res);
          setHistoryLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled && activeHistoryReqRef.current === hReqId) {
          setHistoryLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeTab, selectedLocation?.id]);

  // Load Settings / System Diagnostics tab when active
  const loadSystemSettings = async (forceRefresh = false, keyOverride = adminKey) => {
    const [srcs, memRes, mod] = await Promise.all([
      fetchSources(forceRefresh),
      fetchMemoryDiagnosticsStatus(keyOverride),
      fetchModelInfo(forceRefresh)
    ]);
    setSourcesData(srcs);
    if (memRes?.ok) {
      setMemoryData(memRes.data);
      setMemoryError(null);
    } else {
      setMemoryData(null);
      if (memRes?.status === 401) {
        setMemoryError('Admin API key required (401). Enter X-API-Key below.');
      } else if (memRes?.status === 503) {
        setMemoryError('Admin diagnostics disabled on server (503: ADMIN_API_KEY unset).');
      } else {
        setMemoryError(memRes?.detail || 'Memory diagnostics unavailable.');
      }
    }
    setModelMeta(mod);
  };

  useEffect(() => {
    if (activeTab === 'settings') {
      loadSystemSettings();
    }
  }, [activeTab]);

  const loadDetailForLocation = async (locId, locObj = null, forceRefresh = false) => {
    const reqId = ++activeReqRef.current;
    const targetLoc = locObj || (locations || []).find((l) => l && l.id === locId);
    if (!targetLoc) return;

    setLocationDetail(null);
    setLiveWeather(null);
    setHistoryData(null);
    setEvacuationRoute(null);
    setSafeShelters([]);
    setThresholdAlert(null);

    // Fast-path: Instantly fetch direct weather (<250ms) to update forecast and rainfall charts
    if (targetLoc.latitude && targetLoc.longitude) {
      fetchDirectOpenMeteo(targetLoc.latitude, targetLoc.longitude, forceRefresh).then((directW) => {
        if (activeReqRef.current === reqId && directW) {
          setLiveWeather(directW);
        }
      }).catch((err) => {
        console.warn('Fast direct weather error:', err);
      });
    }

    // Heavy background fetch: full multi-satellite indices (Sentinel-2, Sentinel-1, NASA FIRMS) & ML prediction
    try {
      const detail = await fetchLocationDetail(locId, targetLoc, forceRefresh);
      if (activeReqRef.current !== reqId || !detail) return;

      setLocationDetail(detail);
      setThresholdAlert(detail.threshold_alert || null);
      if (detail.weather) {
        setLiveWeather(detail.weather);
      }
      if (detail.location) {
        const syncedId = detail.location.id ?? locId;
        setLocations((prev) =>
          (prev || []).map((item) =>
            item && item.id === syncedId ? mergeLocationDetail(item, detail) : item
          )
        );
        setSelectedLocation((prev) => {
          if (activeReqRef.current !== reqId) return prev;
          return mergeLocationDetail(prev || locObj || detail.location, detail);
        });
      }
    } catch (err) {
      console.warn(`Location detail fetch error for id ${locId}:`, err);
    }
  };

  const handleSelectLocation = (loc) => {
    setSelectedLocation(loc);
    loadDetailForLocation(loc.id, loc);
  };

  // When state changes in cascade filter, update district dropdown and center map
  const handleStateChange = (st) => {
    setSelectedState(st);
    setSelectedDistrict('');
    if (st) {
      const match = locations.find((l) => l.state === st);
      if (match) handleSelectLocation(match);
    }
  };

  const handleDistrictChange = (dist) => {
    setSelectedDistrict(dist);
    if (dist) {
      const match = findDistrictMatch(locations, selectedState, dist);
      if (match) handleSelectLocation(match);
    }
  };

  // Available districts for the currently selected state
  const activeStateObj = hierarchy.find((h) => h.state === selectedState);
  const availableDistricts = activeStateObj ? activeStateObj.districts : [];

  // Filter locations based on cascade controls
  const filteredLocations = filterLocationsList(locations, {
    state: selectedState,
    district: selectedDistrict,
    riskTier: selectedRiskTier,
  });

  // Counts for top cards over filtered locations
  const { highCount, modCount, lowCount } = computeRiskCounts(filteredLocations);

  return (
    <div className="flex min-h-screen bg-[#f1f5f9] text-slate-800">
      {/* Left Sidebar */}
      <Sidebar
        activeTab={activeTab}
        setActiveTab={setActiveTab}
        unreadAlertCount={alerts.filter((a) => !a.is_read).length}
        onOpenAssistant={() => setIsAiAssistantOpen(true)}
      />

      {/* Main Content Body */}
      <div className="flex-1 flex flex-col min-w-0">
        <TopHeader
          locations={locations}
          selectedLocation={selectedLocation}
          onSelectLocation={handleSelectLocation}
          unreadAlertCount={alerts.filter((a) => !a.is_read).length}
          onOpenAlerts={() => setActiveTab('alerts')}
          onOpenAssistant={() => setIsAiAssistantOpen(true)}
        />

        <main className="flex-1 p-5 lg:p-6 space-y-5 max-w-[1600px] mx-auto w-full">
          {backendError && !loading && (
            <div className="bg-amber-50 border border-amber-200 rounded-2xl p-4 flex flex-col sm:flex-row items-start sm:items-center justify-between gap-3 text-amber-900 shadow-sm">
              <div className="flex items-start space-x-3">
                <AlertTriangle className="w-5 h-5 text-amber-600 flex-shrink-0 mt-0.5" />
                <div className="text-xs space-y-1">
                  <span className="font-bold text-amber-800 text-sm block">Backend API Connecting / Standby</span>
                  <p className="text-amber-700 leading-relaxed">
                    Render free instances sleep when inactive. Connecting to live backend at <code className="bg-amber-100 px-1.5 py-0.5 rounded text-[11px] font-mono font-semibold">ai-land-slide-alert.onrender.com</code>.
                  </p>
                </div>
              </div>
              <button
                onClick={() => loadAllData(true)}
                className="px-3.5 py-1.5 bg-amber-600 hover:bg-amber-700 text-white rounded-xl text-xs font-semibold flex items-center space-x-1.5 transition-all shadow-sm flex-shrink-0"
              >
                <RefreshCw className="w-3.5 h-3.5" />
                <span>Retry Connection</span>
              </button>
            </div>
          )}

          {/* HIERARCHICAL STATE -> DISTRICT CASCADE SELECTOR BAR */}
          <div className="bg-white p-3.5 rounded-2xl border border-slate-200/90 shadow-sm flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center space-x-2">
              <div className="w-7 h-7 rounded-lg bg-emerald-50 text-emerald-700 flex items-center justify-center">
                <Globe2 className="w-4 h-4" />
              </div>
              <div>
                <span className="text-xs font-bold text-slate-800 block leading-tight">
                  All-India Geographic Hierarchy
                </span>
                <span className="text-[10px] text-slate-400 font-medium">
                  {hierarchy.length} States & UTs • {locations.length} Monitored Districts/Sectors
                </span>
              </div>
            </div>

            {/* Cascade Dropdowns */}
            <div className="flex flex-wrap items-center gap-2 text-xs">
              {/* 1. State Selector */}
              <div className="flex items-center space-x-1">
                <span className="text-slate-400 font-medium text-[11px]">State:</span>
                <select
                  value={selectedState}
                  onChange={(e) => handleStateChange(e.target.value)}
                  className="px-2.5 py-1.5 bg-slate-50 border border-slate-200 rounded-lg text-xs font-semibold text-slate-800 focus:outline-none focus:ring-2 focus:ring-emerald-500/20"
                >
                  <option value="">All India (28 States + 8 UTs)</option>
                  {hierarchy.map((h) => (
                    <option key={h.state} value={h.state}>
                      {h.state} {h.hazard_monitoring_active ? '★ (High Hazard)' : ''}
                    </option>
                  ))}
                </select>
              </div>

              {/* 2. District Selector */}
              <div className="flex items-center space-x-1">
                <span className="text-slate-400 font-medium text-[11px]">District:</span>
                <select
                  value={selectedDistrict}
                  onChange={(e) => handleDistrictChange(e.target.value)}
                  disabled={!selectedState}
                  className="px-2.5 py-1.5 bg-slate-50 border border-slate-200 rounded-lg text-xs font-semibold text-slate-800 focus:outline-none focus:ring-2 focus:ring-emerald-500/20 disabled:opacity-50"
                >
                  <option value="">
                    {selectedState ? 'All Districts in State' : 'Select State First'}
                  </option>
                  {availableDistricts.map((d) => (
                    <option key={d} value={d}>
                      {d}
                    </option>
                  ))}
                </select>
              </div>

              {/* 3. Risk Tier Filter */}
              <div className="flex items-center space-x-1">
                <span className="text-slate-400 font-medium text-[11px]">Hazard:</span>
                <select
                  value={selectedRiskTier}
                  onChange={(e) => setSelectedRiskTier(e.target.value)}
                  className="px-2.5 py-1.5 bg-slate-50 border border-slate-200 rounded-lg text-xs font-semibold text-slate-800 focus:outline-none focus:ring-2 focus:ring-emerald-500/20"
                >
                  <option value="">All Hazard Tiers</option>
                  <option value="High+Critical">High &amp; Critical (≥60%)</option>
                  <option value="Critical">Critical Hazard (≥80%)</option>
                  <option value="High">High Hazard (60-79%)</option>
                  <option value="Moderate">Moderate Hazard (35-59%)</option>
                  <option value="Low">Low Hazard / Plain (&lt;35%)</option>
                </select>
              </div>

              {(selectedState || selectedDistrict || selectedRiskTier) && (
                <button
                  onClick={() => {
                    setSelectedState('');
                    setSelectedDistrict('');
                    setSelectedRiskTier('');
                  }}
                  className="px-2 py-1 text-[11px] text-slate-500 hover:text-red-600 font-medium transition-colors"
                >
                  Reset
                </button>
              )}
            </div>
          </div>

          {/* TAB 1: MAIN DASHBOARD */}
          {activeTab === 'dashboard' && (
            <>
              {thresholdAlert?.breach && (
                <div className="bg-red-50 border border-red-200 rounded-2xl p-3.5 flex items-center justify-between gap-3 text-red-900 shadow-xs">
                  <div className="flex items-center space-x-2.5 text-xs">
                    <AlertTriangle className="w-4 h-4 text-red-600 flex-shrink-0" />
                    <div>
                      <span className="font-bold uppercase tracking-wide mr-1.5">
                        Threshold Breach ({thresholdAlert.level || thresholdAlert.severity || 'ALERT'}):
                      </span>
                      <span>{thresholdAlert.message}</span>
                    </div>
                  </div>
                  <button
                    onClick={() => setActiveTab('alerts')}
                    className="px-2.5 py-1 bg-red-600 hover:bg-red-700 text-white rounded-lg text-[11px] font-semibold flex-shrink-0"
                  >
                    View Alerts
                  </button>
                </div>
              )}

              {/* Row 1: Stat Cards + Live Weather */}
              <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-4">
                <StatCard
                  title="Total Districts / Sites"
                  value={filteredLocations.length}
                  change={selectedState || selectedDistrict || selectedRiskTier ? 'Filtered' : 'All India'}
                  changeType="up"
                  subtitle={selectedState || '28 States & 8 UTs'}
                  type="total"
                  onClick={() => setActiveTab('live-map')}
                />
                <StatCard
                  title="High Risk Districts"
                  value={highCount}
                  change="Critical"
                  changeType="up"
                  subtitle="Himalayan & Ghats corridor"
                  type="high"
                  onClick={() => {
                    setSelectedRiskTier('High+Critical');
                    setActiveTab('live-map');
                  }}
                />
                <StatCard
                  title="Moderate Risk Areas"
                  value={modCount}
                  change="Watch"
                  changeType="up"
                  subtitle="Under rainfall observation"
                  type="moderate"
                  onClick={() => {
                    setSelectedRiskTier('Moderate');
                    setActiveTab('live-map');
                  }}
                />
                <StatCard
                  title="Low Hazard / Plains"
                  value={lowCount}
                  change="Stable"
                  changeType="up"
                  subtitle="Generally non-mountainous"
                  type="low"
                  onClick={() => {
                    setSelectedRiskTier('Low');
                    setActiveTab('live-map');
                  }}
                />
                <WeatherCard
                  weather={liveWeather}
                  locationName={`${selectedLocation?.name || 'Gangtok'}, ${selectedLocation?.state || 'Sikkim'}`}
                  onViewForecast={() => setActiveTab('weather')}
                />
              </div>

              {/* Row 2: Leaflet GIS Map + Location Details + Alerts/Forecast Column */}
              <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
                {/* Center-Left: Leaflet GIS Interactive Map (6 Cols) */}
                <div className="lg:col-span-6 min-h-[460px]">
                  <RiskMap
                    locations={filteredLocations}
                    selectedLocation={selectedLocation}
                    onSelectLocation={handleSelectLocation}
                    customZoom={selectedDistrict ? 9 : selectedState ? 7 : 5}
                    evacuationRoute={evacuationRoute}
                    safeShelters={safeShelters}
                  />
                </div>

                {/* Center-Right: Selected Location Details Panel OR Evacuation Panel (3 Cols) */}
                <div className="lg:col-span-3 min-h-[460px]">
                  {isEvacuationOpen && selectedLocation ? (
                    <EvacuationPanel
                      location={selectedLocation}
                      onClose={() => {
                        setIsEvacuationOpen(false);
                        setEvacuationRoute(null);
                        setSafeShelters([]);
                      }}
                      onRouteSelected={(route, shelters) => {
                        setEvacuationRoute(route);
                        setSafeShelters(shelters);
                      }}
                    />
                  ) : (
                    <LocationDetails
                      location={selectedLocation}
                      liveWeather={liveWeather}
                      prediction={locationDetail?.location?.id === selectedLocation?.id ? locationDetail?.prediction : null}
                      onClose={() => setSelectedLocation(null)}
                      onOpenAnalysis={() => setIsAnalysisOpen(true)}
                      onOpenSimulation={() => setIsSimulationOpen(true)}
                      onOpenEvacuation={() => setIsEvacuationOpen(true)}
                    />
                  )}
                </div>

                {/* Right Column: Recent Alerts + 5-Day Forecast (3 Cols) */}
                <div className="lg:col-span-3 space-y-4 flex flex-col justify-between">
                  <AlertList
                    alerts={alerts}
                    onSelectAlert={(a) => {
                      const loc = locations.find((l) => l.id === a.location_id);
                      if (loc) handleSelectLocation(loc);
                    }}
                    onViewAll={() => setActiveTab('alerts')}
                  />
                  <ForecastCard
                    forecast={liveWeather?.forecast_5d}
                    onViewMore={() => setActiveTab('weather')}
                  />
                </div>
              </div>

              {/* Row 3: Analytics Row (Risk Distribution, Rainfall Trend, High-Risk Table) */}
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
                <RiskDistributionChart
                  highCount={highCount}
                  moderateCount={modCount}
                  lowCount={lowCount}
                />
                <RainfallChart
                  rainfallTrend={liveWeather?.rainfall_trend_7d}
                />
                <HighRiskTable
                  locations={filteredLocations}
                  onSelectLocation={handleSelectLocation}
                  onViewAll={() => setActiveTab('live-map')}
                />
              </div>

              {/* Row 4: Early Warning System Action Banner */}
              <EarlyWarningBanner onManageAlerts={() => setActiveTab('alerts')} />
            </>
          )}

          {/* TAB 2: LIVE MAP EXPANDED VIEW */}
          {activeTab === 'live-map' && (
            <div className="grid grid-cols-1 lg:grid-cols-4 gap-5">
              <div className="lg:col-span-3 min-h-[620px]">
                <RiskMap
                  locations={filteredLocations}
                  selectedLocation={selectedLocation}
                  onSelectLocation={handleSelectLocation}
                  customZoom={selectedDistrict ? 9 : selectedState ? 7 : 5}
                  evacuationRoute={evacuationRoute}
                  safeShelters={safeShelters}
                />
              </div>
              <div className="lg:col-span-1 min-h-[620px]">
                {isEvacuationOpen && selectedLocation ? (
                  <EvacuationPanel
                    location={selectedLocation}
                    onClose={() => {
                      setIsEvacuationOpen(false);
                      setEvacuationRoute(null);
                      setSafeShelters([]);
                    }}
                    onRouteSelected={(route, shelters) => {
                      setEvacuationRoute(route);
                      setSafeShelters(shelters);
                    }}
                  />
                ) : (
                  <LocationDetails
                    location={selectedLocation}
                    liveWeather={liveWeather}
                    prediction={locationDetail?.location?.id === selectedLocation?.id ? locationDetail?.prediction : null}
                    onClose={() => setSelectedLocation(null)}
                    onOpenAnalysis={() => setIsAnalysisOpen(true)}
                    onOpenSimulation={() => setIsSimulationOpen(true)}
                    onOpenEvacuation={() => setIsEvacuationOpen(true)}
                  />
                )}
              </div>
            </div>
          )}

          {/* TAB 3: RISK ANALYSIS */}
          {activeTab === 'risk-analysis' && (
            <div className="space-y-5">
              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm flex items-center justify-between">
                <div>
                  <h2 className="text-base font-bold text-slate-900">
                    National Multi-Hazard & SHAP Explainability Dashboard
                  </h2>
                  <p className="text-xs text-slate-500 mt-0.5">
                    Analyzing geotechnical triggers across Himalayas, Western Ghats, and Northeast India.
                  </p>
                </div>
                <button
                  disabled={!selectedLocation}
                  onClick={() => selectedLocation && setIsAnalysisOpen(true)}
                  className="px-4 py-2 bg-slate-900 hover:bg-slate-800 disabled:opacity-50 disabled:cursor-not-allowed text-white rounded-xl text-xs font-semibold flex items-center space-x-1.5"
                >
                  <TrendingUp className="w-3.5 h-3.5 text-emerald-400" />
                  <span>{selectedLocation ? `Inspect Selected Location (${selectedLocation.name})` : 'Select a Location First'}</span>
                </button>
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 gap-5">
                <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm space-y-3">
                  <h3 className="text-xs font-bold text-slate-800 uppercase tracking-wide">
                    National Geomorphology & Hazard Zonation
                  </h3>
                  <p className="text-xs text-slate-600 leading-relaxed">
                    LANDSAFE-NER covers high-landslide zones across <strong>Northeast India</strong> (Sikkim, Assam, Arunachal, Meghalaya, Nagaland, Manipur, Mizoram, Tripura), the <strong>Himalayan belt</strong> (Uttarakhand, Himachal Pradesh, J&K, Ladakh), and the <strong>Western Ghats</strong> (Kerala Wayanad/Idukki, Maharashtra Raigad/Pune, Karnataka Kodagu, Tamil Nadu Nilgiris).
                  </p>
                  <div className="space-y-2 pt-2 text-xs">
                    <div className="flex justify-between font-medium">
                      <span>Tier 1: Full Hazard Monitoring (Himalayas & Ghats)</span>
                      <span className="font-bold text-emerald-700 bg-emerald-50 px-2 py-0.5 rounded border border-emerald-200">
                        Active ML + Satellite
                      </span>
                    </div>
                    <div className="flex justify-between font-medium">
                      <span>Tier 2: Non-Mountainous Plain Districts</span>
                      <span className="font-bold text-slate-600 bg-slate-100 px-2 py-0.5 rounded border border-slate-200">
                        Low Hazard Notice
                      </span>
                    </div>
                  </div>
                </div>

                <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm space-y-3">
                  <h3 className="text-xs font-bold text-slate-800 uppercase tracking-wide">
                    What-If Simulation Sandbox
                  </h3>
                  <p className="text-xs text-slate-600 leading-relaxed">
                    Test hypothetical extreme rainfall, slope modifications, and snowmelt triggers across any monitored district in India.
                  </p>
                  <button
                    disabled={!selectedLocation}
                    onClick={() => selectedLocation && setIsSimulationOpen(true)}
                    className="w-full mt-4 py-2.5 bg-emerald-600 hover:bg-emerald-700 disabled:opacity-50 disabled:cursor-not-allowed text-white rounded-xl text-xs font-semibold flex items-center justify-center space-x-2 transition-all shadow-sm"
                  >
                    <span>{selectedLocation ? 'Launch Scenario Simulation Sandbox' : 'Select a Location to Simulate'}</span>
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* TAB 4: WEATHER & FORECAST */}
          {activeTab === 'weather' && (
            <div className="space-y-5">
              {selectedLocation && (
                <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
                  <WeatherCard
                    weather={liveWeather}
                    locationName={`${selectedLocation.name}, ${selectedLocation.state}`}
                  />
                  <ForecastCard
                    forecast={liveWeather?.forecast_5d}
                  />
                  <RainfallChart
                    rainfallTrend={liveWeather?.rainfall_trend_7d}
                  />
                </div>
              )}

              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm">
                <div className="flex items-center justify-between mb-4">
                  <div>
                    <h2 className="text-base font-bold text-slate-900">
                      All-India Meteorological Station Network
                    </h2>
                    <p className="text-xs text-slate-500">
                      Live 24/7 ingestion via Open-Meteo API across monitored states and districts.
                    </p>
                  </div>
                  <DataSourceTag source={liveWeather?.source || 'Open-Meteo'} status={liveWeather?.status} />
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4 pt-2">
                  {filteredLocations.slice(0, 12).map((loc) => (
                    <div
                      key={loc.id}
                      onClick={() => handleSelectLocation(loc)}
                      className={`p-3.5 rounded-xl border cursor-pointer transition-all ${
                        selectedLocation?.id === loc.id
                          ? 'border-emerald-500 bg-emerald-50/40 shadow-xs'
                          : 'border-slate-200 hover:border-slate-300 hover:bg-slate-50'
                      }`}
                    >
                      <div className="flex justify-between items-start">
                        <div>
                          <h4 className="font-bold text-slate-900 text-xs">{loc.name}</h4>
                          <span className="text-[11px] text-slate-500">{loc.district}, {loc.state}</span>
                        </div>
                        <span className="text-xs font-bold text-slate-800">
                          {loc.rainfall_24h != null ? `${loc.rainfall_24h} mm` : '--'}
                        </span>
                      </div>
                      <div className="mt-2 text-[10px] text-slate-400 flex justify-between">
                        <span>Elevation: {loc.elevation}m</span>
                        <span className={`font-semibold ${loc.rainfall_24h != null ? 'text-emerald-600' : 'text-slate-400'}`}>
                          {loc.rainfall_24h != null ? 'Open-Meteo Live' : 'Click to Load Live'}
                        </span>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}

          {/* TAB: NOTIFICATIONS & SMS DISPATCH */}
          {activeTab === 'notifications' && (
            <NotificationPanel
              locations={locations}
              selectedLocation={selectedLocation}
            />
          )}

          {/* TAB 5: ALERTS */}
          {activeTab === 'alerts' && (
            <div className="space-y-4">
              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm flex items-center justify-between">
                <div>
                  <h2 className="text-base font-bold text-slate-900">
                    Active Early Warnings & Threshold Monitoring
                  </h2>
                  <p className="text-xs text-slate-500">
                    Automated breach notifications triggered when risk index or 24h precipitation exceeds thresholds.
                  </p>
                </div>
                <span className="text-xs font-bold text-red-600 bg-red-50 border border-red-200 px-3 py-1 rounded-full">
                  {alerts.length} Active Notifications
                </span>
              </div>

              {alerts.length === 0 ? (
                <div className="bg-white p-10 rounded-2xl border border-slate-200/90 shadow-sm text-center space-y-2">
                  <ShieldCheck className="w-8 h-8 text-emerald-500 mx-auto" />
                  <h3 className="text-sm font-bold text-slate-800">No Active Threshold Alerts</h3>
                  <p className="text-xs text-slate-500 max-w-md mx-auto">
                    Under zero-fabrication rules, alerts are only emitted when real observed precipitation breaches documented thresholds.
                  </p>
                </div>
              ) : (
                <div className="space-y-3">
                  {alerts.map((alert) => {
                    const sev = String(alert.severity || '').toUpperCase();
                    const isSevere = sev === 'CRITICAL' || sev === 'WARNING' || sev === 'HIGH';
                    return (
                      <div
                        key={alert.id}
                        className="bg-white p-4 rounded-xl border border-slate-200/90 shadow-sm flex items-start justify-between gap-4"
                      >
                        <div className="flex items-start space-x-3.5">
                          <div
                            className={`w-9 h-9 rounded-xl flex items-center justify-center flex-shrink-0 ${
                              isSevere
                                ? 'bg-red-50 text-red-600 border border-red-200'
                                : 'bg-amber-50 text-amber-600 border border-amber-200'
                            }`}
                          >
                            <AlertTriangle className="w-5 h-5" />
                          </div>
                          <div>
                            <div className="flex items-center space-x-2">
                              <h4 className="text-xs font-bold text-slate-900">{alert.title}</h4>
                              <span className="text-[10px] bg-slate-100 text-slate-600 px-1.5 py-0.5 rounded font-medium">
                                {alert.hazard_type}
                              </span>
                            </div>
                            <p className="text-xs text-slate-600 mt-1 leading-relaxed">
                              {alert.message}
                            </p>
                            <div className="flex items-center space-x-3 text-[10px] text-slate-400 mt-2">
                              <span className="font-semibold text-slate-700">{alert.location_name}, {alert.state}</span>
                              <span>•</span>
                              <span>{alert.created_at}</span>
                            </div>
                          </div>
                        </div>

                        <button
                          onClick={() => {
                            const loc = locations.find((l) => l.id === alert.location_id);
                            if (loc) {
                              handleSelectLocation(loc);
                              setActiveTab('dashboard');
                            }
                          }}
                          className="px-3 py-1.5 bg-slate-100 hover:bg-slate-200 text-slate-700 rounded-lg text-xs font-medium flex-shrink-0 transition-colors"
                        >
                          Locate on Map
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {/* TAB 6: HISTORICAL DATA */}
          {activeTab === 'history' && (
            <div className="space-y-5">
              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="text-base font-bold text-slate-900">
                    Historical Telemetry & Antecedent Saturation — {selectedLocation?.name || 'Select District'}
                  </h2>
                  <p className="text-xs text-slate-500 mt-0.5">
                    7-day precipitation history, 10-day Antecedent Saturation Index (ASI), stored weather archive, and nearby seismic events.
                  </p>
                </div>
                <button
                  onClick={() => {
                    if (selectedLocation?.id) {
                      const hReqId = ++activeHistoryReqRef.current;
                      setHistoryLoading(true);
                      fetchHistory(selectedLocation.id, true).then((res) => {
                        if (activeHistoryReqRef.current === hReqId) {
                          setHistoryData(res);
                          setHistoryLoading(false);
                        }
                      });
                    }
                  }}
                  className="px-3.5 py-1.5 bg-slate-900 hover:bg-slate-800 text-white rounded-xl text-xs font-semibold flex items-center space-x-1.5"
                >
                  <RefreshCw className={`w-3.5 h-3.5 ${historyLoading ? 'animate-spin' : ''}`} />
                  <span>Refresh History</span>
                </button>
              </div>

              <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
                <div className="lg:col-span-2">
                  <RainfallChart rainfallTrend={historyData?.rainfall_trend_7d || liveWeather?.rainfall_trend_7d} />
                </div>
                <div className="bg-white p-5 rounded-2xl border border-slate-200/90 shadow-sm space-y-3 text-xs">
                  <h3 className="font-bold text-slate-900 text-xs uppercase tracking-wider">
                    Antecedent Saturation Index (10-Day ASI)
                  </h3>
                  <div className="p-3.5 bg-slate-50 rounded-xl border border-slate-200">
                    <span className="text-[10px] text-slate-500 block">Computed ASI (decay = 0.85)</span>
                    <span className="text-2xl font-extrabold text-slate-900">
                      {historyData?.antecedent_saturation_index != null
                        ? `${historyData.antecedent_saturation_index} mm`
                        : 'No DB Observations'}
                    </span>
                  </div>
                  <p className="text-[11px] text-slate-500 leading-relaxed">
                    ASI accumulates past daily rainfall using exponential hydrological decay to capture subsurface soil saturation before slope failure.
                  </p>
                </div>
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 gap-5">
                <div className="bg-white p-5 rounded-2xl border border-slate-200/90 shadow-sm space-y-3 text-xs">
                  <h3 className="font-bold text-slate-900">Stored Weather Observations ({historyData?.db_observations?.length || 0})</h3>
                  {historyData?.db_observations?.length > 0 ? (
                    <div className="overflow-x-auto max-h-60 overflow-y-auto border border-slate-100 rounded-xl">
                      <table className="w-full text-left text-[11px]">
                        <thead className="bg-slate-50 text-slate-500 uppercase text-[10px]">
                          <tr>
                            <th className="px-3 py-2">Time (UTC)</th>
                            <th className="px-3 py-2">Source</th>
                            <th className="px-3 py-2">24h Rain</th>
                            <th className="px-3 py-2">Flag</th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-slate-100">
                          {historyData.db_observations.map((obs, idx) => (
                            <tr key={idx}>
                              <td className="px-3 py-1.5 font-mono text-slate-600">{String(obs.observation_time || '').slice(0, 16).replace('T', ' ')}</td>
                              <td className="px-3 py-1.5 font-semibold text-slate-800">{obs.source_id}</td>
                              <td className="px-3 py-1.5">{obs.rainfall_24h_mm != null ? `${obs.rainfall_24h_mm} mm` : '--'}</td>
                              <td className="px-3 py-1.5">{obs.quality_flag}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  ) : (
                    <p className="text-slate-400 py-4">No persisted DB observations yet for this district.</p>
                  )}
                </div>

                <div className="bg-white p-5 rounded-2xl border border-slate-200/90 shadow-sm space-y-3 text-xs">
                  <h3 className="font-bold text-slate-900">Nearby Seismic Events (±3° Corridor)</h3>
                  {historyData?.nearby_hazard_events?.length > 0 ? (
                    <div className="space-y-2 max-h-60 overflow-y-auto">
                      {historyData.nearby_hazard_events.map((ev) => (
                        <div key={ev.id} className="p-2.5 bg-slate-50 rounded-lg border border-slate-200 flex justify-between items-center">
                          <div>
                            <span className="font-bold text-slate-800">M{ev.magnitude ?? '--'} {ev.hazard_type}</span>
                            <span className="text-[10px] text-slate-500 block">Depth: {ev.depth_km ?? '--'} km • {ev.source}</span>
                          </div>
                          <span className="text-[10px] font-mono text-slate-500">{String(ev.event_time || '').slice(0, 16).replace('T', ' ')}</span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <p className="text-slate-400 py-4">No recorded seismic events stored in local corridor archive.</p>
                  )}
                </div>
              </div>
            </div>
          )}

          {/* TAB 7: REPORTS & EXPORT */}
          {activeTab === 'reports' && (
            <div className="space-y-5">
              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm">
                <h2 className="text-base font-bold text-slate-900">
                  National Hazard Assessment Report Generation
                </h2>
                <p className="text-xs text-slate-500 mt-1">
                  Export hazard assessment briefs (JSON & PDF) with academic disclaimers, terrain intelligence, FoS, and SHAP logs.
                </p>

                <div className="mt-5 space-y-3">
                  {filteredLocations.slice(0, 8).map((loc) => (
                    <div
                      key={loc.id}
                      className="flex flex-wrap items-center justify-between gap-2 p-3.5 bg-slate-50 rounded-xl border border-slate-200/80"
                    >
                      <div>
                        <span className="font-bold text-slate-800 text-xs">{loc.name}</span>
                        <span className="text-slate-500 text-xs ml-2">({loc.district}, {loc.state})</span>
                        <div className="text-[10px] text-slate-400 mt-0.5">
                          Tier: {loc.coverage_tier} • Elevation: {loc.elevation}m • Slope: {loc.slope}°
                        </div>
                      </div>

                      <div className="flex items-center gap-2">
                        <button
                          onClick={async () => {
                            const rep = await exportReport(loc.id);
                            if (rep) {
                              const blob = new Blob([JSON.stringify(rep, null, 2)], { type: 'application/json' });
                              const url = URL.createObjectURL(blob);
                              const a = document.createElement('a');
                              a.href = url;
                              a.download = `LANDSAFE_Report_${loc.name.replace(/\s+/g, '_')}.json`;
                              a.click();
                              URL.revokeObjectURL(url);
                            }
                          }}
                          className="px-3 py-1.5 bg-white hover:bg-slate-100 text-slate-800 border border-slate-300 rounded-lg text-xs font-semibold flex items-center space-x-1.5 transition-colors shadow-2xs"
                        >
                          <Download className="w-3.5 h-3.5 text-slate-500" />
                          <span>JSON</span>
                        </button>
                        <a
                          href={exportReportPdfUrl(loc.id)}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="px-3 py-1.5 bg-emerald-600 hover:bg-emerald-700 text-white rounded-lg text-xs font-semibold flex items-center space-x-1.5 transition-colors shadow-2xs"
                        >
                          <FileText className="w-3.5 h-3.5" />
                          <span>PDF</span>
                        </a>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}

          {/* TAB 8: SETTINGS & SYSTEM HEALTH */}
          {activeTab === 'settings' && (
            <div className="space-y-5">
              <div className="bg-white p-5 rounded-2xl border border-slate-200 shadow-sm flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="text-base font-bold text-slate-900">
                    System Settings, Ingestion Health & Diagnostics
                  </h2>
                  <p className="text-xs text-slate-500 mt-0.5">
                    Live provider health, manual ingestion triggers, process RAM telemetry, and ML model calibration notice.
                  </p>
                </div>
                <button
                  onClick={() => loadSystemSettings(true)}
                  className="px-3.5 py-1.5 bg-slate-900 hover:bg-slate-800 text-white rounded-xl text-xs font-semibold flex items-center space-x-1.5"
                >
                  <RefreshCw className="w-3.5 h-3.5" />
                  <span>Refresh Status</span>
                </button>
              </div>

              {sourceMsg && (
                <div className="p-3 bg-slate-900 text-white rounded-xl text-xs flex justify-between items-center">
                  <span>{sourceMsg}</span>
                  <button onClick={() => setSourceMsg(null)} className="text-slate-400 hover:text-white">✕</button>
                </div>
              )}

              {/* Optional Operator X-API-Key for protected admin endpoints (/debug/memory, /sources/*/trigger) */}
              <div className="bg-white p-4 rounded-2xl border border-slate-200/90 shadow-sm flex flex-wrap items-center justify-between gap-3 text-xs">
                <div>
                  <span className="font-bold text-slate-800 block">Operator Admin Access (Optional X-API-Key)</span>
                  <span className="text-[11px] text-slate-500">
                    Required for RAM diagnostics and manual source triggers when ADMIN_API_KEY is enabled on the backend.
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <input
                    type="password"
                    value={adminKey}
                    onChange={(e) => setAdminKey(e.target.value)}
                    placeholder="Enter X-API-Key"
                    className="px-3 py-1.5 bg-slate-50 border border-slate-200 rounded-lg text-xs text-slate-800 focus:outline-none focus:ring-2 focus:ring-emerald-500/20"
                  />
                  <button
                    onClick={() => loadSystemSettings(true, adminKey)}
                    className="px-3 py-1.5 bg-slate-800 hover:bg-slate-900 text-white rounded-lg text-xs font-semibold"
                  >
                    Apply
                  </button>
                </div>
              </div>

              {memoryError && (
                <div className="p-3 bg-amber-50 border border-amber-200 text-amber-800 rounded-xl text-xs">
                  {memoryError}
                </div>
              )}

              {/* Memory & Model Diagnostics */}
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
                <div className="bg-white p-4 rounded-2xl border border-slate-200/90 shadow-sm space-y-1">
                  <div className="flex items-center space-x-2 text-slate-700 font-bold">
                    <Server className="w-4 h-4 text-emerald-600" />
                    <span>Process RAM Usage</span>
                  </div>
                  <p className="text-2xl font-extrabold text-slate-900">
                    {memoryData?.process_memory?.rss_mb != null ? `${memoryData.process_memory.rss_mb} MB` : '--'}
                  </p>
                  <p className="text-[11px] text-slate-500">
                    Budget: {memoryData?.process_memory?.render_budget_mb ?? 512} MB ({memoryData?.process_memory?.memory_pressure_pct ?? '--'}%)
                  </p>
                </div>

                <div className="bg-white p-4 rounded-2xl border border-slate-200/90 shadow-sm space-y-1">
                  <div className="flex items-center space-x-2 text-slate-700 font-bold">
                    <Database className="w-4 h-4 text-blue-600" />
                    <span>In-Memory Caches</span>
                  </div>
                  <p className="text-sm font-bold text-slate-900 pt-1">
                    Weather: {memoryData?.caches?.weather_cache_entries ?? 0} • Satellite: {memoryData?.caches?.satellite_cache_entries ?? 0}
                  </p>
                  <p className="text-[11px] text-slate-500">
                    Locations Cached: {memoryData?.caches?.locations_cached ?? locations.length}
                  </p>
                </div>

                <div className="bg-white p-4 rounded-2xl border border-slate-200/90 shadow-sm space-y-1">
                  <div className="flex items-center space-x-2 text-slate-700 font-bold">
                    <Activity className="w-4 h-4 text-amber-600" />
                    <span>Model Status</span>
                  </div>
                  <p className="text-sm font-bold text-slate-900 pt-1">
                    {modelMeta?.best_model || 'XGBoost'} ({modelMeta?.calibration || 'UNCALIBRATED'})
                  </p>
                  <p className="text-[11px] text-slate-500">
                    SHAP Lazy Loaded: {memoryData?.ml_status?.shap_explainer_loaded ? 'Yes' : 'On-Demand'}
                  </p>
                </div>
              </div>

              {/* Data Source Health Table */}
              <div className="bg-white p-5 rounded-2xl border border-slate-200/90 shadow-sm space-y-3">
                <h3 className="text-xs font-bold text-slate-900 uppercase tracking-wider">
                  Registered Data Sources ({sourcesData?.total_sources ?? 0})
                </h3>
                <div className="overflow-x-auto border border-slate-200 rounded-xl">
                  <table className="w-full text-left text-xs">
                    <thead className="bg-slate-50 text-slate-500 text-[10px] uppercase">
                      <tr>
                        <th className="px-3 py-2">Source</th>
                        <th className="px-3 py-2">Provider</th>
                        <th className="px-3 py-2">Status</th>
                        <th className="px-3 py-2">Verified</th>
                        <th className="px-3 py-2">Last Attempt</th>
                        <th className="px-3 py-2 text-right">Action</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-slate-100">
                      {(sourcesData?.sources || []).map((src) => (
                        <tr key={src.id} className="hover:bg-slate-50">
                          <td className="px-3 py-2 font-bold text-slate-800">{src.id}</td>
                          <td className="px-3 py-2 text-slate-600">{src.provider}</td>
                          <td className="px-3 py-2">
                            <span className={`px-2 py-0.5 rounded-full text-[10px] font-bold ${
                              src.health?.status === 'FRESH'
                                ? 'bg-emerald-50 text-emerald-700 border border-emerald-200'
                                : src.health?.status === 'DEGRADED'
                                ? 'bg-amber-50 text-amber-700 border border-amber-200'
                                : 'bg-slate-100 text-slate-600 border border-slate-200'
                            }`}>
                              {src.health?.status || 'UNKNOWN'}
                            </span>
                          </td>
                          <td className="px-3 py-2 text-[11px]">{src.is_verified ? 'Yes' : 'Pending'}</td>
                          <td className="px-3 py-2 text-[11px] text-slate-500 max-w-[220px] truncate">{src.health?.last_attempt_status || '--'}</td>
                          <td className="px-3 py-2 text-right">
                            <button
                              disabled={triggeringSource === src.id}
                              onClick={async () => {
                                setTriggeringSource(src.id);
                                const res = await triggerSourceIngestion(src.id, adminKey);
                                const errMsg = res.status === 401
                                  ? 'Unauthorized (401) — enter valid X-API-Key above'
                                  : res.status === 503
                                  ? 'Admin endpoints disabled on server (503)'
                                  : (res.data?.detail || 'Failed');
                                setSourceMsg(res.ok ? `Triggered ${src.id}: ${res.data?.status || 'OK'}` : `Trigger ${src.id}: ${errMsg}`);
                                setTriggeringSource(null);
                                loadSystemSettings(true, adminKey);
                              }}
                              className="px-2.5 py-1 bg-slate-100 hover:bg-emerald-50 text-slate-700 hover:text-emerald-700 rounded-lg text-[11px] font-semibold inline-flex items-center gap-1 disabled:opacity-50"
                            >
                              <Play className="w-3 h-3" />
                              <span>{triggeringSource === src.id ? 'Running...' : 'Trigger'}</span>
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </div>
          )}

          {/* Academic Prototype Disclaimer in Footer */}
          <DisclaimerFooter />
        </main>
      </div>

      {/* Interactive Modals */}
      <SimulationModal
        location={selectedLocation}
        isOpen={isSimulationOpen}
        onClose={() => setIsSimulationOpen(false)}
      />

      <ShapExplanationModal
        location={selectedLocation}
        detailData={locationDetail?.location?.id === selectedLocation?.id ? locationDetail : null}
        isOpen={isAnalysisOpen}
        onClose={() => setIsAnalysisOpen(false)}
      />

      {/* AI Weather & Hazard Assistant Slide-over Drawer */}
      <AiAssistantPanel
        isOpen={isAiAssistantOpen}
        onClose={() => setIsAiAssistantOpen(false)}
        selectedLocation={selectedLocation}
        onSelectLocation={handleSelectLocation}
      />
    </div>
  );
}
