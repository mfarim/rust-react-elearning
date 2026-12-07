import { defineMessages } from '../define';

export const credentials = defineMessages({
  id: {
    title: 'Password Sementara',
    warning:
      'Password ini hanya ditampilkan sekali. Unduh atau salin sekarang, lalu berikan ke masing-masing pengguna. Mereka wajib menggantinya saat login pertama.',
    colName: 'Nama',
    colLogin: 'Email',
    colId: 'NIS/NIP',
    colPassword: 'Password Sementara',
    copy: 'Salin',
    copied: 'Tersalin',
    downloadCsv: 'Unduh CSV',
    done: 'Sudah Saya Simpan',
    confirmClose: 'Password ini tidak bisa ditampilkan lagi. Yakin sudah disimpan?',
  },
  en: {
    title: 'Temporary Passwords',
    warning:
      'These passwords are shown only once. Download or copy them now and hand each one to its user. Everyone must change it at first sign-in.',
    colName: 'Name',
    colLogin: 'Email',
    colId: 'NIS/NIP',
    colPassword: 'Temporary Password',
    copy: 'Copy',
    copied: 'Copied',
    downloadCsv: 'Download CSV',
    done: 'I Have Saved Them',
    confirmClose: 'These passwords cannot be shown again. Are you sure you saved them?',
  },
});
