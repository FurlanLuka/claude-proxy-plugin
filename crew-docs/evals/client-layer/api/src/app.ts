import express from 'express';
import { organizations } from './routes/organizations';

export const app = express();

app.use(express.json());
app.use('/v1/organizations', organizations);
