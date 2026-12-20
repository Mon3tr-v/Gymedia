import { createContext, useContext } from "react";

export interface AdminUser {
  id: number;
  username: string;
}

export interface AuthCtx {
  user: AdminUser | null;
  login: (token: string, user: AdminUser) => void;
  logout: () => void;
}

export const AuthContext = createContext<AuthCtx>({
  user: null,
  login: () => {},
  logout: () => {},
});

export function useAuth() {
  return useContext(AuthContext);
}
