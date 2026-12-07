import React, { useState } from 'react';
import { Copy, Download, KeyRound } from 'lucide-react';
import { useI18n } from '../../i18n';

/** One account created by an admin, with the temporary password the server generated for it. */
export interface IssuedCredential {
  name: string;
  email: string;
  identifier?: string;
  temporaryPassword: string;
}

interface Props {
  credentials: IssuedCredential[];
  onClose: () => void;
}

const csvCell = (value: string): string => {
  // Quote every cell and neutralise leading formula characters so Excel never evaluates them.
  const safe = /^[=+\-@\t\r]/.test(value) ? `'${value}` : value;
  return `"${safe.replace(/"/g, '""')}"`;
};

/**
 * Shows server-generated temporary passwords exactly once. Nothing here is stored: closing the
 * dialog discards the passwords, so the admin is asked to copy or download them first.
 */
export const CredentialsDialog: React.FC<Props> = ({ credentials, onClose }) => {
  const { t } = useI18n();
  const [copied, setCopied] = useState<number | null>(null);
  const [saved, setSaved] = useState(false);

  if (credentials.length === 0) return null;

  const copy = async (index: number, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(index);
      setSaved(true);
    } catch {
      // Clipboard can be unavailable on plain HTTP; the text stays selectable in the table.
    }
  };

  const downloadCsv = () => {
    const header = [t('credentials.colName'), t('credentials.colLogin'), t('credentials.colId'), t('credentials.colPassword')];
    const rows = credentials.map((c) => [c.name, c.email, c.identifier ?? '', c.temporaryPassword]);
    const csv = [header, ...rows].map((row) => row.map(csvCell).join(',')).join('\r\n');
    const url = URL.createObjectURL(new Blob(['﻿' + csv], { type: 'text/csv;charset=utf-8' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = `temporary-passwords-${new Date().toISOString().slice(0, 10)}.csv`;
    a.click();
    URL.revokeObjectURL(url);
    setSaved(true);
  };

  const close = () => {
    if (saved || confirm(t('credentials.confirmClose'))) onClose();
  };

  return (
    <div className="fixed inset-0 z-[60] bg-slate-900/60 backdrop-blur-xs flex items-center justify-center p-4" role="dialog" aria-modal="true">
      <div className="bg-white rounded-3xl max-w-2xl w-full p-6 shadow-2xl">
        <div className="flex items-center space-x-2 mb-2">
          <KeyRound className="w-5 h-5 text-amber-600" />
          <h3 className="text-lg font-bold text-slate-900">{t('credentials.title')}</h3>
        </div>
        <p className="text-xs text-amber-800 bg-amber-50 border border-amber-200 rounded-xl p-3 mb-4">{t('credentials.warning')}</p>

        <div className="max-h-80 overflow-auto border border-slate-200 rounded-xl">
          <table className="w-full text-left text-xs">
            <thead className="bg-slate-50 text-slate-500 uppercase tracking-wider sticky top-0">
              <tr>
                <th className="px-3 py-2">{t('credentials.colName')}</th>
                <th className="px-3 py-2">{t('credentials.colLogin')}</th>
                <th className="px-3 py-2">{t('credentials.colId')}</th>
                <th className="px-3 py-2">{t('credentials.colPassword')}</th>
                <th className="px-3 py-2" />
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-100">
              {credentials.map((c, i) => (
                <tr key={`${c.email}-${i}`}>
                  <td className="px-3 py-2 font-semibold text-slate-800">{c.name}</td>
                  <td className="px-3 py-2 text-slate-600">{c.email}</td>
                  <td className="px-3 py-2 font-mono text-slate-600">{c.identifier ?? '-'}</td>
                  <td className="px-3 py-2 font-mono font-bold text-slate-900 select-all">{c.temporaryPassword}</td>
                  <td className="px-3 py-2 text-right">
                    <button
                      type="button"
                      onClick={() => copy(i, c.temporaryPassword)}
                      className="inline-flex items-center space-x-1 text-emerald-700 hover:text-emerald-600 cursor-pointer"
                    >
                      <Copy className="w-3.5 h-3.5" />
                      <span>{copied === i ? t('credentials.copied') : t('credentials.copy')}</span>
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <div className="flex justify-end space-x-3 pt-4">
          <button
            type="button"
            onClick={downloadCsv}
            className="px-4 py-2 border border-slate-300 rounded-xl text-slate-700 hover:bg-slate-50 text-sm flex items-center space-x-1.5 cursor-pointer"
          >
            <Download className="w-4 h-4" />
            <span>{t('credentials.downloadCsv')}</span>
          </button>
          <button
            type="button"
            onClick={close}
            className="px-5 py-2 bg-emerald-600 hover:bg-emerald-500 text-white font-medium rounded-xl text-sm cursor-pointer"
          >
            {t('credentials.done')}
          </button>
        </div>
      </div>
    </div>
  );
};
