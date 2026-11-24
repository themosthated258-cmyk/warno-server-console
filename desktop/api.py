import http.client
import json


class ApiError(Exception):
    pass


class ApiClient:
    def __init__(self, host='127.0.0.1', port=0, timeout=10):
        self.host = host
        self.port = int(port)
        self.timeout = timeout

    def call(self, name, *args):
        conn = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        try:
            payload = json.dumps(list(args), ensure_ascii=False).encode('utf-8')
            conn.request('POST', '/api/' + name, body=payload,
                         headers={'Content-Type': 'application/json; charset=utf-8'})
            response = conn.getresponse()
            raw = response.read()
            if response.status != 200:
                raise ApiError('本机 Api HTTP %d' % response.status)
            try:
                result = json.loads(raw.decode('utf-8')) if raw else {}
            except (UnicodeDecodeError, ValueError):
                raise ApiError('本机 Api 返回了无效 JSON')
            if isinstance(result, dict) and result.get('error') and not result.get('ok', False):
                raise ApiError(str(result['error']))
            return result
        except ApiError:
            raise
        except Exception as exc:
            raise ApiError('本机 Api 连接失败: %s' % exc)
        finally:
            conn.close()
