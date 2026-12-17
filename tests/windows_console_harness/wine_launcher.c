#include <windows.h>
#include <stdio.h>
int main(void) {
 SECURITY_ATTRIBUTES sa={sizeof(sa),NULL,TRUE};
 HANDLE in=CreateFileW(L"CONIN$", GENERIC_READ|GENERIC_WRITE, FILE_SHARE_READ|FILE_SHARE_WRITE,&sa,OPEN_EXISTING,0,NULL);
 HANDLE out=CreateFileW(L"CONOUT$", GENERIC_READ|GENERIC_WRITE, FILE_SHARE_READ|FILE_SHARE_WRITE,&sa,OPEN_EXISTING,0,NULL);
 if(in==INVALID_HANDLE_VALUE || out==INVALID_HANDLE_VALUE){fprintf(stderr,"failed con %lu\n",GetLastError()); return 10;}
 STARTUPINFOW si={0};si.cb=sizeof(si);si.dwFlags=STARTF_USESTDHANDLES;si.hStdInput=in;si.hStdOutput=out;si.hStdError=out;PROCESS_INFORMATION pi={0};wchar_t command[]=L"cmd.exe";
 if(!CreateProcessW(NULL,command,NULL,NULL,TRUE,0,NULL,NULL,&si,&pi)){fprintf(stderr,"failed child %lu\n",GetLastError());return 11;}
 WaitForSingleObject(pi.hProcess,INFINITE);CloseHandle(pi.hThread);CloseHandle(pi.hProcess);CloseHandle(in);CloseHandle(out);return 0;
}
