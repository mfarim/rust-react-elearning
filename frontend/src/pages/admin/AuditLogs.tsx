import React, { useCallback, useEffect, useState } from 'react';
import { RefreshCw, ScrollText } from 'lucide-react';
import api from '../../api/client';
import type { ApiResponse, AuditLogEntry } from '../../types';
import { useI18n, type MessageKey } from '../../i18n';

const PAGE_SIZE = 50;

const FILTERS: { value: string; label: MessageKey }[] = [
  { value: '', label: 'auditLog.filterAll' },
  { value: 'auth.login', label: 'auditLog.filterLogin' },
  { value: 'auth.password', label: 'auditLog.filterPassword' },
  { value: 'impersonation.', label: 'auditLog.filterImpersonation' },
  { value: 'user.', label: 'auditLog.filterAccounts' },
];

/** Failed sign-ins and anything done while impersonating stand out. */
const actionTone = (action: string): string => {
  if (action === 'auth.login.failed') return 'bg-rose-100 text-rose-700';
  if (action.includes('impersonation')) return 'bg-amber-100 text-amber-700';
  if (action.endsWith('.deleted')) return 'bg-slate-200 text-slate-700';
  return 'bg-emerald-100 text-emerald-700';
};

export const AuditLogs: React.FC = () => {
  const { t, locale } = useI18n();
  const [entries, setEntries] = useState<AuditLogEntry[]>([]);
  const [filter, setFilter] = useState('');
  const [loading, setLoading] = useState(true);
  const [hasMore, setHasMore] = useState(false);

  const load = useCallback(
    async (before?: number) => {
      try {
        setLoading(true);
        const params = new URLSearchParams({ limit: String(PAGE_SIZE) });
        if (filter) params.set('action', filter);
        if (before) params.set('before', String(before));
        const res = await api.get<ApiResponse<AuditLogEntry[]>>(`/admin/audit-logs?${params}`);
        const page = res.data.data;
        setEntries((prev) => (before ? [...prev, ...page] : page));
        setHasMore(res.data.data.length === PAGE_SIZE);
      } catch {
        alert(t('auditLog.loadFailed'));
      } finally {
        setLoading(false);
      }
    },
    [filter, t],
  );

  useEffect(() => {
    load();
  }, [load]);

  const details = (entry: AuditLogEntry): string =>
    Object.entries(entry.details ?? {})
      .map(([key, value]) => `${key}: ${typeof value === 'object' ? JSON.stringify(value) : String(value)}`)
      .join(' · ');

  return (
    <div className="space-y-6">
      <div className="flex flex-col md:flex-row md:items-center justify-between gap-4">
        <div>
          <h2 className="text-2xl font-bold text-slate-900 tracking-tight">{t('auditLog.title')}</h2>
          <p className="text-xs text-slate-500 mt-1">{t('auditLog.subtitle')}</p>
        </div>
        <div className="flex items-center gap-2">
          <select
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            className="bg-white border border-slate-300 text-slate-700 text-xs font-medium rounded-xl px-3 py-2.5 focus:outline-none focus:ring-1 focus:ring-emerald-500"
          >
            {FILTERS.map((f) => (
              <option key={f.value} value={f.value}>
                {t(f.label)}
              </option>
            ))}
          </select>
          <button
            onClick={() => load()}
            className="bg-white border border-slate-300 text-slate-700 hover:bg-slate-50 font-medium px-3.5 py-2 rounded-xl text-xs flex items-center space-x-1.5 cursor-pointer"
          >
            <RefreshCw className="w-4 h-4" />
            <span>{t('auditLog.refresh')}</span>
          </button>
        </div>
      </div>

      <div className="bg-white rounded-2xl border border-slate-200 shadow-xs overflow-hidden">
        {loading && entries.length === 0 ? (
          <div className="p-8 text-center text-slate-500">{t('auditLog.loading')}</div>
        ) : entries.length === 0 ? (
          <div className="p-12 text-center text-slate-500">
            <ScrollText className="w-12 h-12 mx-auto text-slate-300 mb-3" />
            <p className="text-base font-medium">{t('auditLog.empty')}</p>
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left border-collapse text-xs min-w-[900px]">
              <thead>
                <tr className="bg-slate-50 border-b border-slate-200 font-semibold text-slate-500 uppercase tracking-wider">
                  <th className="px-4 py-3">{t('auditLog.colTime')}</th>
                  <th className="px-4 py-3">{t('auditLog.colActor')}</th>
                  <th className="px-4 py-3">{t('auditLog.colAction')}</th>
                  <th className="px-4 py-3">{t('auditLog.colTarget')}</th>
                  <th className="px-4 py-3">{t('auditLog.colDetails')}</th>
                  <th className="px-4 py-3">{t('auditLog.colIp')}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-100">
                {entries.map((e) => (
                  <tr key={e.id} className="hover:bg-slate-50/80 align-top">
                    <td className="px-4 py-3 whitespace-nowrap text-slate-600">
                      {new Date(e.createdAt).toLocaleString(locale, { dateStyle: 'short', timeStyle: 'medium' })}
                    </td>
                    <td className="px-4 py-3">
                      <div className="font-semibold text-slate-800">{e.actorEmail}</div>
                      {e.impersonatorEmail && (
                        <div className="text-amber-700">{t('auditLog.viaAdmin', { email: e.impersonatorEmail })}</div>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <span className={`font-mono font-semibold px-2 py-0.5 rounded-full ${actionTone(e.action)}`}>{e.action}</span>
                    </td>
                    <td className="px-4 py-3 font-mono text-slate-600">
                      {e.targetType ? `${e.targetType} #${e.targetId}` : '-'}
                    </td>
                    <td className="px-4 py-3 text-slate-600 break-all">{details(e) || '-'}</td>
                    <td className="px-4 py-3 font-mono text-slate-500">{e.ipAddress ?? '-'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {hasMore && entries.length > 0 && (
          <div className="p-4 border-t border-slate-100 text-center">
            <button
              onClick={() => load(entries[entries.length - 1].id)}
              disabled={loading}
              className="text-xs font-semibold text-emerald-700 hover:text-emerald-600 cursor-pointer disabled:opacity-50"
            >
              {t('auditLog.loadMore')}
            </button>
          </div>
        )}
      </div>
    </div>
  );
};
