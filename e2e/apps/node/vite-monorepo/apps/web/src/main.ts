import dayjs from 'dayjs';
import { label } from './counter';

const app = document.querySelector<HTMLDivElement>('#app');
if (app) app.textContent = `${label} ${dayjs('2026-01-01').format('YYYY')}`;
