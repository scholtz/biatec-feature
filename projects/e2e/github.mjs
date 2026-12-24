// Stands in for GitHub in the tests: the code and the token are the login.
import { createServer } from 'node:http';

createServer(async (request, response) => {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const form = new URLSearchParams(Buffer.concat(chunks).toString());
  const login = request.headers.authorization?.replace('Bearer ', '');
  response.setHeader('Content-Type', 'application/json');
  if (request.url === '/login/oauth/access_token' && form.get('client_secret') && form.get('code_verifier')) {
    response.end(JSON.stringify({ access_token: form.get('code') }));
  } else if (request.url === '/user' && login) {
    // A stable number for each login.
    const id = [...login].reduce((sum, c) => (sum * 31 + c.charCodeAt(0)) % 2 ** 40, 7);
    response.end(JSON.stringify({ id, login, name: null }));
  } else {
    response.statusCode = 400;
    response.end('{}');
  }
}).listen(8095);
